//! What an agent waits for: leave to do something, or an answer. Shown right above where one writes.

use gugugaga_kit::chrome::{is_composing, is_reading};
use gugugaga_kit::element::*;
use gugugaga_kit::markdown;
use gugugaga_kit::prose::{pieces, Prose};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::rc::Rc;

use super::journal::{Body, Item, State, Tool};
use super::page::TEXT;
use super::tools::{self, Kind as Deed};
use super::Chat;
use crate::desk::keys::Chord;
use crate::desk::parts::*;
use crate::desk::Desk;

#[derive(Debug, PartialEq)]
pub struct Choice {
    pub id: String,
    pub label: String,
    about: String,
    /// What it would look like, as a drawing in letters or some code.
    preview: String,
}

#[derive(Debug, PartialEq)]
pub struct Question {
    pub id: String,
    pub text: String,
    several: bool,
    pub options: Vec<Choice>,
    /// The user may answer in their own words.
    free: bool,
}

/// What the user has filled in so far.
#[derive(Default)]
pub struct Reply {
    chosen: HashMap<String, Vec<String>>,
    /// By question, and what to do instead of what was refused.
    words: HashMap<String, String>,
    sent: bool,
    /// Which of several questions is shown.
    at: usize,
    /// The option whose preview the user looks at.
    pointed: Option<String>,
    /// Only its first line is shown, to read what is above.
    folded: bool,
}

impl Reply {
    fn answers(&self, question: &Question) -> bool {
        let chosen = self.chosen.get(&question.id);
        let words = self.words.get(&question.id);
        chosen.is_some_and(|it| !it.is_empty()) || words.is_some_and(|it| !it.trim().is_empty())
    }
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

pub fn questions(ask: &Value) -> Vec<Question> {
    let read = |it: &Value| {
        let options = it["options"].as_array().into_iter().flatten();
        Question {
            id: text(&it["id"]),
            text: text(&it["question"]),
            several: it["multiSelect"] == true,
            options: options
                .map(|it| Choice {
                    id: text(&it["id"]),
                    label: text(&it["label"]),
                    about: text(&it["description"]),
                    preview: text(&it["preview"]),
                })
                .collect(),
            free: it["freeTextQuestionId"].is_string(),
        }
    };
    match ask["questions"].as_array().filter(|it| !it.is_empty()) {
        Some(all) => all.iter().map(read).collect(),
        None => vec![read(ask)],
    }
}

/// The tool an approval is about, as if it ran already.
fn tool(ask: &Value) -> Tool {
    let detail = ask["detail"].as_str().unwrap_or_default();
    Tool {
        name: text(&ask["toolName"]),
        input: serde_json::from_str(detail).unwrap_or_else(|_| json!({ "description": detail })),
        output: String::new(),
        state: State::Running,
        helper: Value::Null,
    }
}

/// What an approval is about, in one line.
pub fn subject(ask: &Value) -> String {
    let tool = tool(ask);
    if let Some(command) = tool.input["command"].as_str() {
        return command.lines().next().unwrap_or_default().to_owned();
    }
    let told = tools::tell(&tool, "", true);
    if told.what.is_empty() {
        tool.name
    } else {
        told.what
    }
}

fn prose_of(prose: &Prose, text: &str) -> Element {
    prose.column(&pieces(markdown::parse(text)))
}

/// What refuses comes first, and what goes furthest is not the one that stands out.
fn rank(option: &Value) -> u8 {
    match option["intent"].as_str() {
        Some("reject_once" | "reject_always") => 0,
        Some("allow_always") => 1,
        _ => 2,
    }
}

impl Desk {
    fn reply_to(&mut self, chat: &str, item: &str, change: impl FnOnce(&mut Reply)) {
        if let Some(chat) = self.chats.get_mut(chat) {
            change(chat.replies.entry(item.to_owned()).or_default());
        }
    }

    /// Answers once, and lets the user try again when that did not work.
    fn settle_ask(&mut self, chat: &str, item: &str, method: &str, mut params: Value) {
        let mut before = false;
        self.reply_to(chat, item, |it| {
            before = std::mem::replace(&mut it.sent, true)
        });
        if before {
            return;
        }
        params["sessionId"] = json!(chat);
        params["itemId"] = json!(item);
        let (chat, item) = (chat.to_owned(), item.to_owned());
        self.client.call(method, params, move |desk, done| {
            if let Err(error) = done {
                desk.reply_to(&chat, &item, |it| it.sent = false);
                // Somebody else can have answered at the same moment.
                if error != "prompt_already_resolved" {
                    desk.complain(error);
                }
            }
        });
    }

    /// Answers what the current chat waits for by a key, unless something else is being written:
    /// numbers choose, ⌘↩ agrees, and Escape refuses.
    pub(in crate::desk) fn answers(&mut self, chord: &Chord) -> bool {
        let chat = self.current_chat().and_then(|it| self.chats.get(&it));
        let Some((chat, item)) = chat.and_then(|it| Some((it, it.waiting.first()?))) else {
            return false;
        };
        let is_here = chat.writing.focused || is_reading(&self.window);
        if self.is_covered() || !is_here || !chat.writing.is_blank() || is_composing(&self.window) {
            return false;
        }
        let ask = match chat.book.borrow().journal.get(item).map(|it| &it.body) {
            Some(Body::Ask(ask)) => ask.clone(),
            _ => return false,
        };
        let (own, item) = (chat.id.clone(), item.clone());
        let agrees = chord.command && !chord.shift && !chord.option && chord.key == "Enter";
        let refuses = chord.is_plain() && chord.key == "Escape";
        if ask["kind"] == "approval" {
            let wanted = if agrees { 2 } else { 0 };
            let options = ask["options"].as_array().into_iter().flatten();
            let option = options.clone().find(|it| rank(it) == wanted);
            let Some(option) = option.filter(|_| agrees || refuses) else {
                return false;
            };
            let id = text(&option["id"]);
            crate::desk::enter(move |desk| desk.decide(&own, &item, &id, refuses));
            return true;
        }
        let all = questions(&ask);
        if refuses {
            let multi = all.len() > 1;
            crate::desk::enter(move |desk| {
                if multi {
                    desk.reply_to(&own, &item, |it| it.folded = !it.folded);
                } else {
                    desk.skip(&own, &item);
                }
            });
        } else if agrees {
            let count = all.len();
            crate::desk::enter(move |desk| desk.next_question(&own, &item, count));
        } else {
            let at = chat.replies.get(&item).map_or(0, |it| it.at);
            let Some(question) = all.get(at.min(all.len().saturating_sub(1))) else {
                return false;
            };
            let number = chord.key.parse::<usize>().ok();
            let number = number.filter(|it| *it > 0 && chord.is_plain());
            let option = number.and_then(|it| question.options.get(it - 1));
            let Some(id) = option.map(|it| it.id.clone()) else {
                return false;
            };
            let has_previews = question.options.iter().any(|o| !o.preview.is_empty());
            let (question, several, count) = (question.id.clone(), question.several, all.len());
            crate::desk::enter(move |desk| {
                desk.choose(&own, &item, &question, &id, several);
                if !several && !has_previews {
                    desk.go_on(&own, &item, count);
                }
            });
        }
        true
    }

    /// One answer was enough, so the next question follows. What answers all of several is sent only
    /// when the user says so.
    fn go_on(&mut self, chat: &str, item: &str, count: usize) {
        if count < 2 {
            return self.answer(chat, item);
        }
        self.reply_to(chat, item, |it| {
            it.at = (it.at + 1).min(count - 1);
            it.pointed = None;
        });
    }

    /// Goes to the next question, or answers after the last one.
    fn next_question(&mut self, chat: &str, item: &str, count: usize) {
        let mut is_last = true;
        self.reply_to(chat, item, |it| is_last = it.at + 1 >= count);
        if is_last {
            self.answer(chat, item);
        } else {
            self.go_on(chat, item, count);
        }
    }

    fn skip(&mut self, chat: &str, item: &str) {
        self.reply_to(chat, item, |it| {
            it.chosen.clear();
            it.words.clear();
        });
        self.answer(chat, item);
    }

    /// Skips just the current question on a multi-question card, or submits/cancels on the last page.
    fn skip_page(&mut self, chat: &str, item: &str, question_id: &str, count: usize) {
        let mut is_last = true;
        self.reply_to(chat, item, |it| {
            it.chosen.remove(question_id);
            it.words.remove(question_id);
            is_last = it.at + 1 >= count;
            if !is_last {
                it.at = (it.at + 1).min(count - 1);
                it.pointed = None;
            }
        });
        if is_last {
            self.answer(chat, item);
        }
    }

    fn decide(&mut self, chat: &str, item: &str, option: &str, refuses: bool) {
        let mut params = json!({ "optionId": option });
        let mut words = String::new();
        self.reply_to(chat, item, |it| {
            words = it.words.get("").cloned().unwrap_or_default();
        });
        let feedback = words.trim().to_owned();
        let takes_feedback = self
            .chats
            .get(chat)
            .and_then(|c| match &c.book.borrow().journal.get(item)?.body {
                Body::Ask(ask) => Some(ask["declineFeedback"] == true),
                _ => None,
            })
            .unwrap_or(false);
        if refuses && !feedback.is_empty() && takes_feedback {
            params["feedback"] = json!(feedback);
        }
        self.settle_ask(chat, item, "agentSession.respondToApproval", params);
        // For agents that ignore refusal feedback (Codex, Antigravity), send it as the next message.
        if refuses && !feedback.is_empty() && !takes_feedback {
            let cid = chat.to_owned();
            let envelope = json!({
                "sessionId": chat,
                "clientOperationId": crate::backend::new_id(),
            });
            let body = super::journal::message(&feedback, &[]);
            self.client.call(
                "agentSession.send",
                json!({ "sessionId": cid, "envelope": envelope, "body": body }),
                |_, _| {},
            );
        }
    }

    /// Chooses an answer. Picking on single-choice clears custom words for that question.
    fn choose(&mut self, chat: &str, item: &str, question: &str, option: &str, several: bool) {
        self.reply_to(chat, item, |it| {
            let chosen = it.chosen.entry(question.to_owned()).or_default();
            let known = chosen.iter().position(|it| it == option);
            if !several {
                chosen.clear();
                it.words.remove(question);
            }
            match known {
                Some(at) if several => {
                    chosen.remove(at);
                }
                _ => chosen.push(option.to_owned()),
            }
        });
    }

    fn answer(&mut self, chat: &str, item: &str) {
        let mut answers = Vec::new();
        self.reply_to(chat, item, |it| {
            let mut ids: Vec<&String> = it.chosen.keys().chain(it.words.keys()).collect();
            ids.sort();
            ids.dedup();
            for id in ids {
                let chosen = it.chosen.get(id).cloned().unwrap_or_default();
                let words = it.words.get(id).map(|it| it.trim()).unwrap_or_default();
                if chosen.is_empty() && words.is_empty() {
                    continue;
                }
                let mut answer = json!({ "questionId": id, "optionIds": chosen });
                if !words.is_empty() {
                    answer["other"] = json!(words);
                }
                answers.push(answer);
            }
        });
        let params = json!({ "answers": answers });
        self.settle_ask(chat, item, "agentSession.respondToQuestion", params);
    }

    /// Give the options room while leaving a real, editable composer below them.
    pub(super) fn compact_question(&self, chat: &Chat, high: f64) -> bool {
        if high >= 510.0
            || !chat.writing.is_blank()
            || chat.code_block.open
            || chat.schedule.open
            || chat.editing_queued.is_some()
        {
            return false;
        }
        let Some(id) = chat.waiting.first() else {
            return false;
        };
        !chat.replies.get(id).is_some_and(|it| it.folded)
            && matches!(chat.book.borrow().journal.get(id).map(|it|&it.body),
                        Some(Body::Ask(body)) if body["kind"]=="question")
    }

    pub(super) fn expand_while_answering(&mut self, id: &str) {
        if let Some(chat) = self.chats.get_mut(id) {
            if let Some(request) = chat.waiting.first() {
                chat.replies.entry(request.clone()).or_default().folded = true;
            }
            chat.writing.focused = true;
        }
    }

    pub(in crate::desk) fn show_pending_question(&mut self, id: &str) {
        if let Some(chat) = self.chats.get_mut(id) {
            if let Some(pending) = chat.waiting.first() {
                chat.replies.entry(pending.clone()).or_default().folded = false;
            }
        }
    }

    pub(super) fn ask_card(&self, chat: &Chat, item: &Item, high: f64) -> Element {
        let card = self.chat_prompt_card(chat, item, high < 510.0);
        if !matches!(&item.body, Body::Ask(ask) if ask["kind"] == "question") {
            return card;
        }
        // Budget the whole card, including wrapped titles. A tall header should
        // take space from the choices, never push the composer off the bottom.
        let reserved = if self.compact_question(chat, high) {
            100.0
        } else {
            232.0
        };
        card.max_height((high - reserved).max(240.0))
    }

    /// Both hosts keep the header and the actions in place. Only choices give up
    /// space when the title wraps or the available height changes.
    pub(in crate::desk) fn chat_prompt_card(
        &self,
        chat: &Chat,
        item: &Item,
        compact: bool,
    ) -> Element {
        let Body::Ask(ask) = &item.body else {
            return space();
        };
        let nothing = Reply::default();
        let reply = chat.replies.get(&item.id).unwrap_or(&nothing);
        let inside = if ask["kind"] == "approval" {
            self.approval(chat, &item.id, ask, reply)
        } else {
            self.question(chat, &item.id, ask, reply)
        };
        inside
            .key(format!("ask {}", item.id))
            .fade_in()
            .name("ask")
            .gap(if compact { 7.0 } else { 10.0 })
            .padding(if compact { 10.0 } else { 14.0 })
            .radius(14.0)
            .border(self.theme.warning.alpha(0.45))
            .background(self.theme.card)
            .opacity(if reply.sent { 0.6 } else { 1.0 })
    }

    fn words_field(
        &self,
        chat: &Chat,
        item: &str,
        id: &str,
        reply: &Reply,
        (hint, count, single_choice): (&str, usize, bool),
    ) -> Element {
        let theme = &self.theme;
        let known = reply.words.get(id).map(String::as_str).unwrap_or_default();
        let mut field = typed(theme, known, hint);
        let (own, about, question) = (chat.id.clone(), item.to_owned(), id.to_owned());
        field.changed = Some(hears(move |desk: &mut Desk, text: String| {
            desk.reply_to(&own, &about, |it| {
                if single_choice && !text.trim().is_empty() {
                    it.chosen.remove(&question);
                }
                it.words.insert(question.clone(), text);
            });
        }));
        if !id.is_empty() {
            let (own, about) = (chat.id.clone(), item.to_owned());
            field.key = Some(Rc::new(move |key| {
                let is_enter = matches!(key, Key::Enter { .. });
                if is_enter {
                    let (own, about) = (own.clone(), about.clone());
                    crate::desk::enter(move |desk| desk.next_question(&own, &about, count));
                }
                is_enter
            }));
        }
        boxed(theme, gugugaga_kit::element::field(field).name(hint))
    }

    fn approval(&self, chat: &Chat, item: &str, ask: &Value, reply: &Reply) -> Element {
        let theme = &self.theme;
        let tool = tool(ask);
        let is_plan = ask["subject"]["kind"] == "plan";
        let title = match tools::kind(&tool.name) {
            _ if is_plan => self
                .say("照这个计划做吗？", "Go ahead with this plan?")
                .into(),
            Deed::Run => self
                .say("允许运行这条命令吗？", "Allow this command?")
                .into(),
            Deed::Edit => self.say("允许修改这个文件吗？", "Allow this edit?").into(),
            Deed::Read => self
                .say("允许读取这个文件吗？", "Allow it to read this?")
                .into(),
            _ if self.chinese => format!("允许使用 {} 吗？", tool.name),
            _ => format!("Allow {}?", tool.name),
        };
        let head = self.ask_head(chat, item, reply, ("hand.raised.fill", &title));
        if reply.folded {
            return column([head]);
        }
        let mut parts = vec![head];
        if let Some(about) = ask["description"].as_str().filter(|it| !it.is_empty()) {
            parts.push(words(about, 12.5, theme.muted_foreground).lines(3));
        }
        parts.push(self.matter(chat, ask, &tool, is_plan));
        // Feedback line offered for every agent (Claude passes it directly; Codex/Antigravity send follow-up).
        let agent_name = crate::desk::agents::name(&chat.agent);
        let hint = if is_plan {
            if self.chinese {
                format!("或告诉 {agent_name} 要修改什么…")
            } else {
                format!("Or tell {agent_name} what to change…")
            }
        } else if self.chinese {
            format!("或告诉 {agent_name} 改做什么…")
        } else {
            format!("Or tell {agent_name} what to do instead…")
        };
        parts.push(self.words_field(chat, item, "", reply, (&hint, 1, false)));
        let has_words = reply.words.get("").is_some_and(|w| !w.trim().is_empty());
        let mut buttons = vec![space()];
        let options = ask["options"].as_array().into_iter().flatten();
        let mut options: Vec<&Value> = options.collect();
        options.sort_by_key(|it| rank(it));
        let is_first = self.current_chat().as_deref() == Some(&chat.id)
            && chat.waiting.first().is_some_and(|it| it == item);
        for option in options {
            let id = text(&option["id"]);
            let refuses = rank(option) == 0;
            if has_words && !refuses {
                continue;
            }
            let title = match (option["intent"].as_str(), is_plan, has_words) {
                (Some("reject_once" | "reject_always"), true, true) => self
                    .say("发送并继续规划", "Send and keep planning")
                    .to_owned(),
                (Some("reject_once" | "reject_always"), false, true) => {
                    self.say("拒绝并发送", "Deny and send").to_owned()
                }
                (Some("reject_once" | "reject_always"), true, false) => {
                    self.say("继续规划", "Keep planning").to_owned()
                }
                (Some("reject_once" | "reject_always"), false, false) => {
                    self.say("拒绝", "Refuse").into()
                }
                (Some("allow_always"), _, _) if option["sessionOnly"] == true => {
                    self.say("这次对话都允许", "Allow in this chat").into()
                }
                (Some("allow_always"), _, _) => self.say("始终允许", "Always allow").into(),
                (Some("allow_once"), true, _) => self.say("批准计划", "Approve").into(),
                (Some("allow_once"), false, _) => self.say("允许", "Allow").into(),
                _ => text(&option["label"]),
            };
            let kind = match (rank(option), has_words) {
                (0, true) | (2, false) => Kind::Primary,
                _ => Kind::Secondary,
            };
            let (own, about) = (chat.id.clone(), item.to_owned());
            let act = on(move |desk: &mut Desk| desk.decide(&own, &about, &id, refuses));
            let mod_enter = crate::desk::keys::shortcut("Mod+Enter");
            let key = match rank(option) {
                0 => "esc",
                2 => mod_enter.as_str(),
                _ => "",
            };
            let button = button(theme, &title, kind, act);
            buttons.push(self.with_key(button, kind, if is_first { key } else { "" }));
        }
        parts.push(row(buttons).gap(8.0));
        column(parts)
    }

    /// A button that says which key does the same.
    fn with_key(&self, button: Element, kind: Kind, key: &str) -> Element {
        if key.is_empty() {
            return button;
        }
        let color = match kind {
            Kind::Primary => self.theme.primary_foreground.alpha(0.65),
            _ => self.theme.muted_foreground,
        };
        button.with(words(key, 11.5, color)).gap(7.0)
    }

    fn ask_prose(&self, chat: &Chat) -> Prose<'_> {
        let own = chat.id.clone();
        Prose {
            theme: &self.theme,
            size: TEXT,
            follow: hears(move |desk: &mut Desk, link: String| desk.follow_link(&own, &link)),
            copy: Rc::new(|text: String| gugugaga_kit::clipboard::write(&text)),
            copy_hint: self.say("复制代码", "Copy code"),
            offer: Some(self.quoting(super::quotes::plainly)),
            menu: None,
            more: &|_| String::new(),
            picture: &|_| None,
            diagram: None,
            toggle_task: None,
        }
    }

    /// What is to be allowed: a command, lines that change, a plan.
    fn matter(&self, chat: &Chat, ask: &Value, tool: &Tool, is_plan: bool) -> Element {
        let theme = &self.theme;
        let prose = self.ask_prose(chat);
        if is_plan {
            let plan = ask["subject"]["text"].as_str().unwrap_or_default();
            let mut parts: Vec<Element> = Vec::new();
            if let Some(fp) = ask["subject"]["filePath"]
                .as_str()
                .filter(|s| !s.is_empty())
            {
                let fname = std::path::Path::new(fp)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(fp);
                let (chat_id, path) = (chat.id.clone(), fp.to_owned());
                parts.push(
                    row([
                        icon("doc.text", 11.5, theme.muted_foreground),
                        words(fname, 11.5, theme.muted_foreground).shrink(),
                        icon("arrow.up.right.square", 10.5, theme.muted_foreground),
                    ])
                    .name("open plan file")
                    .hint(fp.to_owned())
                    .gap(5.0)
                    .height(22.0)
                    .pad_x(7.0)
                    .radius(5.0)
                    .background(theme.muted.alpha(0.5))
                    .hover(theme.accent)
                    .on_click(on(move |desk| desk.follow_link(&chat_id, &path))),
                );
            }
            parts.push(scroll([prose_of(&prose, plan)]).up_to(360.0));
            return column(parts).gap(6.0);
        }
        let changes = tools::changes(tool);
        let shown = if let Some(command) = tool.input["command"].as_str() {
            prose.lines(command, "sh", 12.0)
        } else if let Some(change) = changes.first() {
            column([
                words(&change.path, 12.0, theme.muted_foreground),
                prose.lines(change.lines.trim_end(), "diff", 11.5),
            ])
            .gap(6.0)
        } else {
            let input = serde_json::to_string_pretty(&tool.input).unwrap_or_default();
            prose.lines(&input, "json", 11.5)
        };
        column([scroll([shown]).up_to(260.0)])
            .pad(9.0, 12.0, 9.0, 12.0)
            .radius(9.0)
            .clip()
            .background(theme.muted.alpha(if theme.dark { 0.6 } else { 1.0 }))
    }

    /// What the card is about in one line, with a button that folds the rest away.
    fn ask_head(
        &self,
        chat: &Chat,
        item: &str,
        reply: &Reply,
        (sign, title): (&str, &str),
    ) -> Element {
        let theme = &self.theme;
        let (own, about) = (chat.id.clone(), item.to_owned());
        let fold = on(move |desk: &mut Desk| {
            desk.reply_to(&own, &about, |it| it.folded = !it.folded);
        });
        let (arrow, hint) = if reply.folded {
            ("chevron.up", self.say("展开", "Show it"))
        } else {
            (
                "chevron.down",
                self.say("收起，先看上面", "Fold it to read above"),
            )
        };
        let lines = if reply.folded { 1 } else { 6 };
        let remaining = chat.waiting.len().saturating_sub(1);
        let mut header = vec![
            row([icon(sign, 14.0, theme.warning)]).height(18.0),
            words(title, 13.5, theme.foreground)
                .semibold()
                .lines(lines)
                .hint(title)
                .grow(),
        ];
        if remaining > 0 {
            let label = if self.chinese {
                format!("另有 {remaining} 条")
            } else {
                format!("{remaining} more")
            };
            let chat_id = chat.id.clone();
            header.push(
                row([
                    words(label, 11.5, theme.muted_foreground).medium(),
                    icon("arrow.right", 10.0, theme.muted_foreground),
                ])
                .name("next request")
                .hint(self.say("切换待处理的问题", "Switch between pending requests"))
                .height(22.0)
                .pad_x(6.0)
                .gap(4.0)
                .radius(6.0)
                .hover(theme.accent)
                .on_click(on(move |desk| {
                    if let Some(chat) = desk
                        .chats
                        .get_mut(&chat_id)
                        .filter(|chat| chat.waiting.len() > 1)
                    {
                        chat.waiting.rotate_left(1);
                        chat.selected_ask = chat.waiting.first().cloned();
                    }
                })),
            );
        }
        header.push(symbol(theme, arrow, hint, fold.clone()).size(22.0, 20.0));
        row(header).align(Align::Start).gap(8.0).on_click(fold)
    }

    fn question(&self, chat: &Chat, item: &str, ask: &Value, reply: &Reply) -> Element {
        let theme = &self.theme;
        let all = questions(ask);
        let count = all.len();
        let at = reply.at.min(count - 1);
        let question = &all[at];
        let is_simple = count == 1 && !question.several;
        let title = match (count, self.chinese) {
            (1, _) => question.text.clone(),
            (_, true) => format!("{}/{count}  {}", at + 1, question.text),
            (_, false) => format!("{} of {count}  {}", at + 1, question.text),
        };
        let head = self.ask_head(chat, item, reply, ("questionmark.bubble", &title));
        if reply.folded {
            return column([head]);
        }
        let mut inside = Vec::new();
        if question.several && !question.text.contains("可多选") {
            let said = if self.chinese {
                format!("可多选 · 共 {} 项", question.options.len())
            } else {
                format!("Choose any of {} options", question.options.len())
            };
            inside.push(words(said, 12.0, theme.muted_foreground));
        }
        let options = question.options.iter().enumerate();
        inside.extend(options.map(|(number, option)| {
            self.option_row(chat, item, reply, question, (number, option, count))
        }));
        inside.extend(self.option_preview(chat, reply, question));
        if question.free || question.options.is_empty() {
            let hint = self.say("输入你的回答", "Type your answer");
            inside.push(self.words_field(
                chat,
                item,
                &question.id,
                reply,
                (hint, count, !question.several),
            ));
        }
        let mut parts = vec![
            head,
            scroll([column(inside).gap(6.0)])
                .key(format!("question page {at}"))
                .name("question choices")
                .up_to(360.0),
        ];
        let ids = || (chat.id.clone(), item.to_owned());
        let is_first = self.current_chat().as_deref() == Some(&chat.id)
            && chat.waiting.first().is_some_and(|it| it == item);
        let key = |key: &'static str| if is_first { key } else { "" };
        let mut buttons = Vec::new();
        if at > 0 {
            let (own, about) = ids();
            let back = on(move |desk: &mut Desk| {
                desk.reply_to(&own, &about, |it| {
                    (it.at, it.pointed) = (it.at.saturating_sub(1), None);
                });
            });
            buttons.push(button(
                theme,
                self.say("返回", "Back"),
                Kind::Secondary,
                back,
            ));
        }
        buttons.push(space());
        let any_other_answered = all
            .iter()
            .enumerate()
            .any(|(i, q)| i != at && reply.answers(q));
        let (own, about, qid) = (chat.id.clone(), item.to_owned(), question.id.clone());
        let skip = on(move |desk: &mut Desk| desk.skip_page(&own, &about, &qid, count));
        let skip_label = if at + 1 >= count && !reply.answers(question) && any_other_answered {
            self.say("跳过并提交", "Skip and submit")
        } else {
            self.say("跳过", "Skip")
        };
        let skip = button(theme, skip_label, Kind::Secondary, skip);
        buttons.push(self.with_key(
            skip,
            Kind::Secondary,
            if count == 1 { key("esc") } else { "" },
        ));
        let has_previews = question.options.iter().any(|o| !o.preview.is_empty());
        if !is_simple || has_previews || reply.answers(question) || any_other_answered {
            let (own, about) = ids();
            let send = on(move |desk: &mut Desk| desk.next_question(&own, &about, count));
            let title = match at + 1 < count {
                true => self.say("下一步", "Next"),
                false => self.say("提交", "Submit"),
            };
            let send = button(theme, title, Kind::Primary, send);
            let mod_enter = crate::desk::keys::shortcut("Mod+Enter");
            buttons.push(self.with_key(
                send,
                Kind::Primary,
                if is_first { mod_enter.as_str() } else { "" },
            ));
        }
        parts.push(row(buttons).gap(8.0));
        column(parts)
    }

    fn option_row(
        &self,
        chat: &Chat,
        item: &str,
        reply: &Reply,
        question: &Question,
        (number, option, count): (usize, &Choice, usize),
    ) -> Element {
        let theme = &self.theme;
        let chosen = reply.chosen.get(&question.id);
        let is_chosen = chosen.is_some_and(|it| it.contains(&option.id));
        let (clean_label, is_rec) = strip_recommended(&option.label);
        let mut head_line = vec![words(clean_label, 13.0, theme.foreground)
            .medium()
            .lines(4)
            .shrink()];
        if is_rec {
            head_line.push(
                row([words(self.say("推荐", "Recommended"), 10.5, theme.success).medium()])
                    .pad(1.0, 6.0, 1.0, 6.0)
                    .radius(4.0)
                    .background(theme.success.alpha(0.14)),
            );
        }
        let mut told = vec![row(head_line).align(Align::Start).gap(6.0)];
        if !option.about.is_empty() {
            told.push(words(&option.about, 12.0, theme.muted_foreground).lines(4));
        }
        let sign = if is_chosen {
            icon("checkmark", 11.0, theme.primary_foreground)
        } else {
            words((number + 1).to_string(), 11.5, theme.muted_foreground)
        };
        let badge = row([sign])
            .size(20.0, 20.0)
            .justify(Align::Center)
            .radius(6.0)
            .background_if(is_chosen, theme.primary)
            .border(theme.border);
        let ids = || (chat.id.clone(), item.to_owned(), option.id.clone());
        let (asked, several) = (question.id.clone(), question.several);
        let has_previews = question.options.iter().any(|o| !o.preview.is_empty());
        let (own, about, id) = ids();
        let act = on(move |desk: &mut Desk| {
            desk.choose(&own, &about, &asked, &id, several);
            if !several && !has_previews {
                desk.go_on(&own, &about, count);
            }
        });
        let shown = row([badge, column(told).gap(2.0).grow()])
            .name(format!("option {}", option.label))
            .hint(if option.about.is_empty() {
                option.label.clone()
            } else {
                format!("{}\n{}", option.label, option.about)
            })
            .align(Align::Start)
            .gap(10.0)
            .pad(7.0, 10.0, 7.0, 10.0)
            .radius(8.0)
            .background(if is_chosen {
                theme.primary.alpha(0.09)
            } else {
                theme.muted.alpha(0.56)
            })
            .hover(theme.accent)
            .pressed(theme.muted)
            .on_click(act);
        if option.preview.is_empty() {
            return shown;
        }
        let (own, about, id) = ids();
        shown.on_hover(hears(move |desk: &mut Desk, inside: bool| {
            if inside {
                desk.reply_to(&own, &about, |it| it.pointed = Some(id.clone()));
            }
        }))
    }

    /// What the option looks like that is pointed at, or chosen, or the first that has something.
    fn option_preview(&self, chat: &Chat, reply: &Reply, question: &Question) -> Option<Element> {
        let theme = &self.theme;
        let chosen = reply.chosen.get(&question.id).and_then(|it| it.last());
        let wanted = reply.pointed.as_ref().or(chosen);
        let has_one = |it: &&Choice| !it.preview.is_empty();
        let mut all = question.options.iter();
        let shown = all.find(|it| Some(&it.id) == wanted).filter(has_one);
        let shown = shown.or_else(|| question.options.iter().find(has_one))?;
        let shown_text = shown.preview.trim_end();
        let prose = self.ask_prose(chat);
        let inside = if shown_text.contains("```") {
            prose_of(&prose, shown_text)
        } else {
            prose.lines(shown_text, "", 11.5)
        };
        let frame = column([
            words(&shown.label, 11.5, theme.muted_foreground),
            scroll([inside]).up_to(220.0),
        ]);
        Some(
            frame
                .name("option preview")
                .gap(6.0)
                .pad(9.0, 12.0, 10.0, 12.0)
                .radius(9.0)
                .border(theme.border),
        )
    }
}

fn strip_recommended(label: &str) -> (&str, bool) {
    let trimmed = label.trim();
    if let Some(rest) = trimmed.strip_prefix('(') {
        if let Some(close) = rest.find(')') {
            if rest[..close].trim().eq_ignore_ascii_case("recommended") {
                let after = rest[close + 1..].trim_start();
                if !after.is_empty() {
                    return (after, true);
                }
            }
        }
    }
    if let Some(open) = trimmed.rfind('(') {
        if trimmed.ends_with(')')
            && trimmed[open + 1..trimmed.len() - 1]
                .trim()
                .eq_ignore_ascii_case("recommended")
        {
            let before = trimmed[..open].trim_end();
            if !before.is_empty() {
                return (before, true);
            }
        }
    }
    (label, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_is_asked() {
        let all = questions(&json!({ "question": "A?", "questions": [
            { "id": "q0", "question": "A?", "multiSelect": true, "freeTextQuestionId": "q0",
                "options": [{ "id": "x", "label": "X", "description": "d" }] },
            { "id": "q1", "question": "B?" },
        ] }));
        assert_eq!((all.len(), all[0].several, all[0].free), (2, true, true));
        assert_eq!(all[0].options[0].about, "d");
        assert!(!all[1].free && all[1].options.is_empty());
        assert_eq!(questions(&json!({ "question": "C?" }))[0].text, "C?");
    }

    #[test]
    fn strips_recommended_prefix_and_suffix() {
        assert_eq!(
            strip_recommended("(Recommended) 先把当前分支快进到 origin/main 再改"),
            ("先把当前分支快进到 origin/main 再改", true)
        );
        assert_eq!(
            strip_recommended("Option A (Recommended)"),
            ("Option A", true)
        );
        assert_eq!(strip_recommended("Plain option"), ("Plain option", false));
        assert_eq!(strip_recommended("(Recommended)"), ("(Recommended)", false));
    }

    #[test]
    fn says_what_an_approval_is_about() {
        let about =
            |name: &str, detail: &str| subject(&json!({ "toolName": name, "detail": detail }));
        assert_eq!(
            about("Bash", r#"{"command":"rm -rf build\nls"}"#),
            "rm -rf build"
        );
        assert_eq!(about("Edit", r#"{"file_path":"/w/a.rs"}"#), "a.rs");
        assert_eq!(about("Edit", "/w"), "Edit");
        assert_eq!(about("mcp__x__y", "{}"), "mcp__x__y");
    }
}
