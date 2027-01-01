//! Looks for a text in what a terminal has printed, or in a chat. ⌘F opens it.

use gugugaga_kit::element::*;
use gugugaga_kit::terminal::Found;
use std::rc::Rc;

use super::keys::Chord;
use super::parts::*;
use super::Desk;

pub struct Find {
    /// The pane or the chat.
    pub leaf: String,
    pub text: String,
    pub found: Found,
    pub case_sensitive: bool,
    pub regex: bool,
    pub invalid_regex: bool,
    /// The keyboard is in its field, and not in the terminal.
    in_field: bool,
}

impl Desk {
    pub(super) fn open_find(&mut self) {
        let pane = || self.current_pane().and_then(|it| it.1);
        let Some(leaf) = self.current_chat().or_else(pane) else {
            return;
        };
        if let Some(find) = self.find.as_mut().filter(|it| it.leaf == leaf) {
            if find.in_field && !self.chats.contains_key(&leaf) && !self.readers.contains_key(&leaf)
            {
                return self.close_find();
            }
            find.in_field = true;
            return;
        }
        self.close_find();
        let saved_text = self
            .chats
            .get(&leaf)
            .map(|c| c.last_find.clone())
            .or_else(|| self.readers.get(&leaf).map(|r| r.last_find.clone()))
            .unwrap_or_default();
        self.find = Some(Find {
            leaf,
            text: String::new(),
            found: Found::default(),
            case_sensitive: false,
            regex: false,
            invalid_regex: false,
            in_field: true,
        });
        if !saved_text.is_empty() {
            self.look_for(saved_text);
        }
    }

    pub(super) fn close_find(&mut self) {
        let Some(find) = self.find.take() else { return };
        if self.look_in_chat(&find.leaf, "").is_some() {
            self.tree.focus("composer");
            return;
        }
        if self.look_in_reader(&find.leaf, "").is_some() {
            self.tree
                .focus(&format!("{}{}", super::reader::SAY, find.leaf));
            return;
        }
        if let Some(terminal) = self.terminals.get(&find.leaf) {
            terminal.look_for("");
        }
        self.focus_wanted = Some(find.leaf);
    }

    fn look_for(&mut self, text: String) {
        let Some((leaf, case_sensitive, regex)) = self
            .find
            .as_ref()
            .map(|it| (it.leaf.clone(), it.case_sensitive, it.regex))
        else {
            return;
        };
        if let Some(found) = self
            .look_in_chat(&leaf, &text)
            .or_else(|| self.look_in_reader(&leaf, &text))
        {
            if let Some(find) = self.find.as_mut() {
                (find.text, find.found, find.invalid_regex) = (text, found, false);
            }
            return;
        }
        let (found, invalid) = match self.terminals.get(&leaf) {
            Some(terminal) => match terminal.look_for_with(&text, case_sensitive, regex) {
                Ok(found) => (found, false),
                Err(gugugaga_kit::terminal::InvalidPattern) => (Found::default(), true),
            },
            None => (Found::default(), false),
        };
        if let Some(find) = self.find.as_mut() {
            (find.text, find.found, find.invalid_regex) = (text, found, invalid);
        }
    }

    fn toggle_find_option(&mut self, is_regex: bool) {
        let text = match self.find.as_mut() {
            Some(find) => {
                if is_regex {
                    find.regex = !find.regex;
                } else {
                    find.case_sensitive = !find.case_sensitive;
                }
                find.text.clone()
            }
            None => return,
        };
        self.look_for(text);
    }

    fn look_further(&mut self, by: isize) {
        let Some(leaf) = self.find.as_ref().map(|it| it.leaf.clone()) else {
            return;
        };
        let found = self
            .look_further_in_chat(&leaf, by)
            .or_else(|| self.look_further_in_reader(&leaf, by));
        let terminal = || Some(self.terminals.get(&leaf)?.look_further(by));
        if let (Some(find), Some(found)) = (self.find.as_mut(), found.or_else(terminal)) {
            find.found = found;
        }
    }

    /// New output can have the text too.
    pub(super) fn count_found(&mut self) {
        if let Some(find) = self.find.as_mut() {
            if let Some(terminal) = self.terminals.get(&find.leaf) {
                find.found = terminal.found();
            }
        }
    }

    /// ⌘G / ⇧⌘G (and F3 / Shift+F3) step through matches while a find/seek bar is active.
    pub(super) fn take_find_key(&mut self, chord: &Chord) -> bool {
        let is_cmd_g = chord.command && !chord.option && !chord.control && chord.key == "G";
        let is_f3 = !chord.command && !chord.option && !chord.control && chord.key == "F3";
        if !is_cmd_g && !is_f3 {
            return false;
        }
        let by = if chord.shift { -1 } else { 1 };
        if self.is_seeking() {
            super::enter(move |desk| desk.seek_on(by));
            return true;
        }
        if self.find.is_none() {
            return false;
        }
        super::enter(move |desk| desk.look_further(by));
        true
    }

    /// The bar at the top right of the terminal that is searched.
    pub(super) fn find_bar(&self, leaf: &str) -> Option<Element> {
        let (theme, find) = (
            &self.theme,
            self.find.as_ref().filter(|it| it.leaf == leaf)?,
        );
        let is_chat = self.chats.contains_key(leaf) || self.readers.contains_key(leaf);
        let hint = if is_chat {
            self.say("在聊天中查找", "Find in chat")
        } else {
            self.say("在终端中查找", "Find in terminal")
        };
        let mut text = typed(theme, &find.text, hint);
        text.focused = find.in_field;
        text.changed = Some(hears(Self::look_for));
        text.blurred = Some(hears(|desk: &mut Self, ()| {
            if let Some(find) = desk.find.as_mut() {
                find.in_field = false;
            }
        }));
        text.key = Some(Rc::new(move |key| {
            match key {
                // Chats read top-to-bottom (Enter = next/down); terminals grow down (Enter = up).
                Key::Enter { shift, .. } => {
                    let step = if is_chat {
                        if shift {
                            -1
                        } else {
                            1
                        }
                    } else if shift {
                        1
                    } else {
                        -1
                    };
                    super::enter(move |desk| desk.look_further(step));
                }
                Key::Up => super::enter(|desk| desk.look_further(-1)),
                Key::Down => super::enter(|desk| desk.look_further(1)),
                Key::Escape => super::enter(Self::close_find),
                _ => return false,
            }
            true
        }));
        let Found { count, at } = find.found;
        let told = match (find.text.is_empty(), find.invalid_regex, count) {
            (true, _, _) => String::new(),
            (_, true, _) => self.say("正则无效", "Invalid regex").into(),
            (_, false, 0) => self.say("没有找到", "Not found").into(),
            _ => format!("{at}/{count}"),
        };
        let told_color = if find.invalid_regex {
            theme.destructive
        } else {
            theme.muted_foreground
        };
        let mut items = vec![
            icon("magnifyingglass", 13.0, theme.muted_foreground),
            field(text).name("find"),
        ];
        if !is_chat {
            let toggle = |label: &str, active: bool, hint: &str, is_regex: bool| {
                let mut chip = row([words(
                    label,
                    11.0,
                    if active {
                        theme.primary_foreground
                    } else {
                        theme.muted_foreground
                    },
                )
                .mono()
                .medium()])
                .name(hint)
                .hint(hint)
                .justify(Align::Center)
                .size(22.0, 22.0)
                .radius(5.0)
                .hover(if active { theme.primary } else { theme.accent })
                .on_click(on(move |desk| desk.toggle_find_option(is_regex)));
                if active {
                    chip = chip.background(theme.primary);
                }
                chip
            };
            items.push(toggle(
                "Aa",
                find.case_sensitive,
                self.say("区分大小写", "Match Case"),
                false,
            ));
            items.push(toggle(
                ".*",
                find.regex,
                self.say("正则表达式", "Use Regular Expression"),
                true,
            ));
        }
        items.extend([
            words(told, 12.0, told_color).name("found"),
            symbol(
                theme,
                "chevron.up",
                self.say("往上找", "Further up"),
                on(|desk| desk.look_further(-1)),
            ),
            symbol(
                theme,
                "chevron.down",
                self.say("往下找", "Further down"),
                on(|desk| desk.look_further(1)),
            ),
            symbol(
                theme,
                "xmark",
                self.say("关闭查找", "Close"),
                on(Self::close_find),
            ),
        ]);
        let bar = row(items);
        Some(
            bar.key("find bar")
                .gap(4.0)
                .height(36.0)
                .width(if is_chat { 320.0 } else { 376.0 })
                .pad(0.0, 5.0, 0.0, 11.0)
                .radius(9.0)
                .border(theme.border)
                .background(theme.popover)
                .shadow()
                .place(Some(8.0), Some(14.0), None, None),
        )
    }
}
