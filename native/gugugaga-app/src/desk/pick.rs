//! A list to choose from, with a field to look through it: people, labels, branches, or whatever there
//! is too much of for a menu.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use gugugaga_kit::theme::Rgba;
use std::rc::Rc;

use super::palette::fit;
use super::parts::*;
use super::Desk;

const LINE: f64 = 34.0;
/// The most room its list takes.
const TALLEST: f64 = 340.0;

#[derive(Clone)]
pub enum Sign {
    Icon(&'static str, Rgba),
}

#[derive(Clone)]
pub struct Choice {
    pub key: String,
    pub title: String,
    pub detail: String,
    pub sign: Option<Sign>,
}

type Seek = Rc<dyn Fn(&mut Desk, u64, &str)>;

pub struct Pick {
    /// Tells it apart from others when something that was asked for arrives.
    pub id: u64,
    title: String,
    hint: String,
    query: String,
    at: usize,
    /// Rises with every step, to bring the chosen one into sight.
    steps: u64,
    pub choices: Vec<Choice>,
    /// What is chosen already. With `many`, there can be several.
    pub chosen: Vec<String>,
    many: bool,
    /// Whatever is typed can be chosen as well.
    pub free: bool,
    pub loading: bool,
    /// What is still on its way, which adds to the list once it is there.
    pub waits_for: Option<String>,
    pub error: Option<String>,
    /// Looks elsewhere for what is typed, which then need not fit by its letters.
    seek: Option<Seek>,
    done: PickDone,
}

type PickDone = Rc<dyn Fn(&mut Desk, Vec<String>)>;

impl Pick {
    /// One of several.
    pub fn one(title: &str, hint: &str, done: impl Fn(&mut Desk, String) + 'static) -> Self {
        Self::new(title, hint, false, move |desk, mut all| {
            if let Some(one) = all.pop() {
                done(desk, one);
            }
        })
    }

    /// Any number of them. `done` gets all that are chosen in the end.
    pub fn many(title: &str, hint: &str, done: impl Fn(&mut Desk, Vec<String>) + 'static) -> Self {
        Self::new(title, hint, true, done)
    }

    fn new(
        title: &str,
        hint: &str,
        many: bool,
        done: impl Fn(&mut Desk, Vec<String>) + 'static,
    ) -> Self {
        Self {
            id: 0,
            title: title.into(),
            hint: hint.into(),
            query: String::new(),
            at: 0,
            steps: 0,
            choices: Vec::new(),
            chosen: Vec::new(),
            many,
            free: false,
            loading: false,
            waits_for: None,
            error: None,
            seek: None,
            done: Rc::new(done),
        }
    }

    pub fn choices(mut self, choices: Vec<Choice>) -> Self {
        self.choices = choices;
        self
    }

    pub fn chosen(mut self, chosen: Vec<String>) -> Self {
        self.chosen = chosen;
        self
    }

    /// Those that fit, with what is chosen already on top as long as nothing is typed.
    fn shown(&self) -> Vec<Choice> {
        let query = self.query.trim();
        let typed: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(Into::into)
            .collect();
        let score = |it: &Choice| {
            if self.seek.is_some() {
                return Some(0);
            }
            fit(&typed, &it.title.to_lowercase(), &it.detail.to_lowercase())
        };
        let mut all: Vec<(u32, &Choice)> = self
            .choices
            .iter()
            .filter_map(|it| Some((score(it)?, it)))
            .collect();
        if typed.is_empty() {
            all.sort_by_key(|it| !self.chosen.contains(&it.1.key));
        } else {
            all.sort_by_key(|it| std::cmp::Reverse(it.0));
        }
        let mut all: Vec<Choice> = all.into_iter().map(|it| it.1.clone()).collect();
        let is_there = all.iter().any(|it| it.key == query);
        if self.free && !query.is_empty() && !is_there {
            all.push(Choice {
                key: query.to_owned(),
                title: query.to_owned(),
                detail: String::new(),
                sign: None,
            });
        }
        all
    }
}

impl Desk {
    pub(super) fn open_pick(&mut self, mut pick: Pick) {
        if self.draft.is_none() {
            self.uncover();
        }
        self.next_notice += 1;
        pick.id = self.next_notice;
        let (id, seek) = (pick.id, pick.seek.clone());
        self.pick = Some(pick);
        if let Some(seek) = seek {
            seek(self, id, "");
        }
    }

    /// Puts the list away, and nothing that lies below it.
    pub(super) fn leave_pick(&mut self) {
        self.pick = None;
        if !self.is_covered() {
            self.uncover();
        }
        if self.draft.is_some() {
            self.tree.focus("workspace name");
        }
    }

    fn pick_typed(&mut self, text: String) {
        let Some(pick) = self.pick.as_mut() else {
            return;
        };
        (pick.query, pick.at) = (text, 0);
        pick.steps += 1;
        let (id, seek, query) = (pick.id, pick.seek.clone(), pick.query.clone());
        if let Some(seek) = seek {
            pick.loading = true;
            seek(self, id, &query);
        }
    }

    fn step_pick(&mut self, by: isize) {
        if let Some(pick) = self.pick.as_mut() {
            let count = pick.shown().len() as isize;
            if count > 0 {
                pick.at = (pick.at as isize + by).rem_euclid(count) as usize;
                pick.steps += 1;
            }
        }
    }

    /// Return takes the first that fits, unless the list still answers to what was typed before.
    fn take_next(&mut self, key: String) {
        if self.pick.as_ref().is_some_and(|it| !it.loading) {
            self.take_pick(key);
        }
    }

    /// Takes the choice the user saw, which may stand somewhere else by now.
    fn take_pick(&mut self, key: String) {
        let Some(pick) = self.pick.as_mut() else {
            return;
        };
        let shown = pick.shown();
        let Some(choice) = shown.iter().find(|it| it.key == key) else {
            return;
        };
        if !pick.many {
            let done = Rc::clone(&pick.done);
            self.leave_pick();
            return done(self, vec![key]);
        }
        if let Some(at) = pick.chosen.iter().position(|it| *it == key) {
            pick.chosen.remove(at);
        } else {
            // One that was typed has to stay in the list.
            if !pick.choices.iter().any(|it| it.key == key) {
                pick.choices.push(choice.clone());
            }
            pick.chosen.push(key);
        }
    }

    fn end_pick(&mut self) {
        let Some(pick) = self.pick.take() else {
            return;
        };
        self.leave_pick();
        (pick.done)(self, pick.chosen);
    }

    pub(super) fn pick_layer(&self) -> Option<Element> {
        let (theme, pick) = (&self.theme, self.pick.as_ref()?);
        let quiet = theme.muted_foreground;
        let shown = Rc::new(pick.shown());
        let many = pick.many;
        let next = shown.get(pick.at).map(|it| it.key.clone());
        let mut text = typed(theme, &pick.query, &pick.hint);
        text.focused = true;
        text.size = 14.0;
        text.changed = Some(hears(Self::pick_typed));
        text.key = Some(Rc::new(move |key| {
            match key {
                Key::Enter { command: true, .. } if many => super::enter(Self::end_pick),
                Key::Enter { .. } => {
                    if let Some(key) = next.clone() {
                        super::enter(|desk| desk.take_next(key));
                    }
                }
                Key::Up => super::enter(|desk| desk.step_pick(-1)),
                Key::Down => super::enter(|desk| desk.step_pick(1)),
                Key::Escape => super::enter(Self::leave_pick),
                _ => return false,
            }
            true
        }));
        let mut top = vec![field(text).name("look through").grow()];
        if pick.loading {
            top.push(spinner(12.0));
        }
        let mut parts = vec![
            row([words(&pick.title, 12.0, quiet).medium()]).pad(12.0, 16.0, 2.0, 16.0),
            row(top).gap(8.0).height(34.0).pad(0.0, 16.0, 4.0, 16.0),
            line(theme.border),
        ];
        if let Some(error) = &pick.error {
            parts.push(column([words(error, 12.5, theme.destructive).lines(4)]).padding(14.0));
        } else if shown.is_empty() {
            let said = if pick.loading || pick.waits_for.is_some() {
                self.say("正在读取…", "Loading…")
            } else {
                self.say("没有找到", "Nothing found")
            };
            parts.push(row([words(said, 13.0, quiet)]).pad(12.0, 16.0, 14.0, 16.0));
        } else {
            parts.push(self.pick_list(pick, Rc::clone(&shown)));
        }
        if many {
            parts.push(line(theme.border));
            parts.push(
                row([
                    words(
                        if cfg!(windows) {
                            self.say("Ctrl+Enter 完成", "Ctrl+Enter to finish")
                        } else {
                            self.say("⌘↩ 完成", "⌘↩ to finish")
                        },
                        11.5,
                        quiet,
                    )
                    .grow(),
                    button(
                        theme,
                        self.say("取消", "Cancel"),
                        Kind::Quiet,
                        on(Self::leave_pick),
                    )
                    .height(26.0),
                    button(
                        theme,
                        self.say("完成", "Done"),
                        Kind::Primary,
                        on(Self::end_pick),
                    )
                    .height(26.0),
                ])
                .gap(6.0)
                .pad(8.0, 10.0, 8.0, 16.0),
            );
        }
        let panel = column(parts).width(440.0);
        let leave = on(Self::leave_pick);
        Some(floating_over(theme, "pick", panel, (110.0, leave)))
    }

    fn pick_list(&self, pick: &Pick, shown: Rc<Vec<Choice>>) -> Element {
        let theme = self.theme.clone();
        // Return takes nothing as long as something is looked for.
        let next = (!pick.loading).then_some(pick.at);
        let (many, chosen) = (pick.many, pick.chosen.clone());
        let keys = Rc::clone(&shown);
        let count = shown.len();
        let one = move |number: usize| {
            let Some(choice) = shown.get(number) else {
                return space();
            };
            let is_on = chosen.contains(&choice.key);
            let mut parts = Vec::new();
            if many {
                let (sign, color) = if is_on {
                    ("checkmark.square.fill", theme.primary)
                } else {
                    ("square", theme.muted_foreground)
                };
                parts.push(icon(sign, 14.0, color));
            }
            parts.extend(choice.sign.as_ref().map(|it| match it {
                Sign::Icon(name, color) => icon(*name, 13.0, *color),
            }));
            parts.push(words(&choice.title, 13.0, theme.foreground).shrink());
            parts.push(words(&choice.detail, 12.0, theme.muted_foreground).grow());
            if !many && is_on {
                parts.push(icon("checkmark", 12.0, theme.muted_foreground));
            }
            let key = choice.key.clone();
            let inner = row(parts)
                .name(format!("choice {}", choice.key))
                .gap(8.0)
                .height(LINE - 2.0)
                .grow()
                .pad_x(10.0)
                .radius(6.0)
                .background_if(Some(number) == next, theme.accent)
                .hover(theme.accent.alpha(0.6))
                .on_click(on(move |desk| desk.take_pick(key.clone())));
            row([inner]).height(LINE).pad_x(6.0)
        };
        let list = list(List {
            margin: 5.0,
            reveal: Some((pick.steps, pick.at)),
            ..List::new(
                count,
                RowHeight::Exactly(LINE),
                move |at| keys[at].key.clone(),
                one,
            )
        })
        .name("choices");
        column([list]).height((count as f64 * LINE + 10.0).min(TALLEST))
    }
}
