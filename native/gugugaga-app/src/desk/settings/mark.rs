//! How the user chooses what a project is recognized by.

use gugugaga_kit::element::*;
use gugugaga_kit::theme::Rgba;
use serde_json::{json, Value};
use unicode_segmentation::UnicodeSegmentation;

use super::written;
use crate::desk::marks::{clean, drawn, letters_of, Mark, Sign, DRAWINGS};
use crate::desk::model::PLAIN;
use crate::desk::parts::*;
use crate::desk::Desk;

/// The colours a mark can have. The first leaves it to us.
const COLORS: [&str; 8] = [
    PLAIN, "#ef4444", "#f97316", "#eab308", "#22c55e", "#14b8a6", "#8b5cf6", "#ec4899",
];

/// Some that people like for this. All others can be typed.
const EMOJI: [&str; 30] = [
    "🚀", "⭐️", "🔥", "💡", "📦", "🛠", "🧪", "🎨", "📚", "📝", "🧩", "🤖", "🌍", "☁️", "🔒", "📈",
    "💬", "🎵", "🎮", "🌱", "🍊", "🐳", "🦀", "🐍", "🐙", "🦊", "🐼", "🌊", "⚡️", "❤️",
];

/// How a mark is chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Way {
    Letters,
    Drawing,
    Emoji,
    Picture,
}

#[derive(Default)]
pub struct MarkState {
    /// The one that is shown, unless it is that of the present mark.
    way: Option<Way>,
    letters: Option<String>,
    emoji: String,
    website: String,
    /// Somebody is asked for a picture.
    busy: bool,
    trouble: Option<String>,
}

/// The last emoji in a text, as one can only be put behind another.
fn emoji_in(text: &str) -> Option<&str> {
    let is_emoji = |it: &&str| {
        let first = it.chars().next().map_or(0, u32::from);
        let is_letter = (0x3000..0xa000).contains(&first) && ![0x3030, 0x303d].contains(&first);
        // The web interface keeps no longer ones.
        let fits = it.encode_utf16().count() <= 16;
        fits && (it.contains('\u{20e3}')
            || first >= 0x1f000
            || first >= 0x2190 && !is_letter && first < 0xa000)
    };
    text.graphemes(true).rfind(is_emoji)
}

impl Desk {
    fn mark_state(&mut self) -> &mut MarkState {
        &mut self.settings_view.about.mark
    }

    fn set_mark(&mut self, value: Value) {
        let own = self.mark_state();
        (own.trouble, own.busy) = (None, false);
        self.change_project("repoIcon", value);
    }

    fn choose_way(&mut self, way: Way) {
        *self.mark_state() = MarkState {
            way: Some(way),
            ..MarkState::default()
        };
    }

    fn write_letters(&mut self, text: String) {
        let cleaned = clean(&text.to_uppercase());
        self.mark_state().letters = Some(cleaned.clone().unwrap_or_default());
        if let Some(letters) = cleaned {
            self.set_mark(json!({ "type": "letters", "text": letters }));
        }
    }

    fn write_emoji(&mut self, text: &str) {
        let found = emoji_in(text).map(ToOwned::to_owned);
        self.mark_state().emoji = found.clone().unwrap_or_else(|| text.to_owned());
        if let Some(emoji) = found {
            self.set_mark(json!({ "type": "emoji", "emoji": emoji }));
        }
    }

    /// Asks for a picture and takes it. `none` is what the user is told when there is none.
    fn ask_for_mark(&mut self, channel: &str, mut request: Value, none: &'static str) {
        let project = self.settings_view.project.clone();
        request["repoId"] = json!(project);
        let own = self.mark_state();
        (own.busy, own.trouble) = (true, None);
        self.client.ask(channel, vec![request], move |desk, found| {
            if desk.settings_view.project != project {
                return;
            }
            desk.mark_state().busy = false;
            let found = match found {
                Ok(found) => found,
                Err(error) => {
                    desk.mark_state().trouble = Some(error);
                    return;
                }
            };
            // Some say it right away, and some what they made of a file.
            let icon = match (&found["icon"], &found["dataUrl"]) {
                (Value::Null, Value::Null) => found.clone(),
                (Value::Null, picture) => json!({
                    "type": "image", "source": "upload", "src": picture, "label": found["fileName"],
                }),
                (icon, _) => icon.clone(),
            };
            if icon["type"].is_string() {
                desk.set_mark(icon);
            } else if !found.is_null() || !none.is_empty() {
                let unread = desk.say(
                    "这个文件不是能读的图片",
                    "This file is no picture one can read",
                );
                let said = if found["errorCode"].is_string() {
                    unread
                } else {
                    none
                };
                desk.mark_state().trouble = Some(said.into());
            }
        });
    }

    pub(super) fn mark_part(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.about.mark;
        let about = &self.settings_view.about.about;
        let id = written(&about["id"]);
        let present = self.mark_of(&id);
        let way = own.way.unwrap_or(match present.map(|it| &it.sign) {
            Some(Sign::Drawn(_)) => Way::Drawing,
            Some(Sign::Emoji(_)) => Way::Emoji,
            Some(Sign::Picture(_)) => Way::Picture,
            _ => Way::Letters,
        });
        let title = self.say("图标", "Icon");
        let ways = [
            (Way::Letters, self.say("字母", "Letters")),
            (Way::Drawing, self.say("图标", "Icon")),
            (Way::Emoji, self.say("表情", "Emoji")),
            (Way::Picture, self.say("图片", "Picture")),
        ];
        let ways = self.segments(title, &ways, way, |desk, way| desk.choose_way(way));
        let mark = row([self.mark(&id, 40.0)]).name("project mark");
        let mark = mark.on_drop(hears(|desk: &mut Self, files: Vec<String>| {
            if let Some(file) = files.first() {
                desk.ask_for_mark("projectIcons:fromFile", json!({ "path": file }), "");
            }
        }));
        let mut controls = vec![ways];
        if !about["repoIcon"].is_null() {
            let reset = on(|desk: &mut Self| {
                *desk.mark_state() = MarkState::default();
                desk.set_mark(Value::Null);
            });
            let title = self.say("恢复默认", "Reset");
            controls.push(button(theme, title, Kind::Quiet, reset));
        }
        let head = row([
            mark,
            words(title, 13.0, theme.foreground).grow(),
            row(controls).gap(8.0),
        ]);
        let mut rows = vec![head.gap(14.0).pad(11.0, 14.0, 11.0, 14.0)];
        let panel = match way {
            Way::Letters => self.letters_panel(present),
            Way::Drawing => self.drawings_panel(present),
            Way::Emoji => self.emoji_panel(present),
            Way::Picture => self.picture_panel(about),
        };
        rows.push(panel.pad(11.0, 14.0, 11.0, 14.0));
        if matches!(way, Way::Letters | Way::Drawing) {
            rows.push(self.color_row(about));
        }
        self.settings_part("", rows)
    }

    fn color_row(&self, about: &Value) -> Element {
        let theme = &self.theme;
        let chosen = about["badgeColor"].as_str().unwrap_or(PLAIN);
        let swatches = COLORS.iter().map(|color| {
            let ring = if *color == chosen {
                theme.foreground
            } else {
                theme.foreground.alpha(0.0)
            };
            let inner = if *color == PLAIN {
                words(self.say("自动", "Auto"), 12.0, theme.foreground)
            } else {
                let shown = Rgba::read(color).unwrap_or(theme.muted_foreground);
                row([]).size(14.0, 14.0).radius(7.0).background(shown)
            };
            let swatch = row([inner])
                .name(format!("colour {color}"))
                .justify(Align::Center)
                .height(22.0)
                .radius(11.0)
                .border(ring)
                .on_click(on(move |desk: &mut Self| {
                    desk.change_project("badgeColor", json!(color));
                }));
            if *color == PLAIN {
                swatch.pad_x(8.0)
            } else {
                swatch.width(22.0)
            }
        });
        let title = self.say("颜色", "Colour");
        self.settings_row(title, "", vec![row(swatches).gap(4.0)])
    }

    /// A small button that shows what choosing it would look like.
    fn mark_choice(
        &self,
        name: &str,
        shown: Element,
        chosen: bool,
        act: Handler<Click>,
    ) -> Element {
        let theme = &self.theme;
        let made = row([shown]).name(name).hint(name).justify(Align::Center);
        let made = made.size(30.0, 30.0).radius(7.0).hover(theme.accent);
        let made = made.on_click(act);
        if chosen {
            made.background(theme.accent)
                .border(theme.foreground.alpha(0.7))
        } else {
            made
        }
    }

    fn letters_panel(&self, present: Option<&Mark>) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.about.mark;
        let shown = match present.map(|it| &it.sign) {
            Some(Sign::Letters(letters)) => letters.clone(),
            _ => String::new(),
        };
        let hint = self.say("一两个字", "1–2 letters");
        let mut field = typed(theme, own.letters.as_ref().unwrap_or(&shown), hint);
        field.changed = Some(hears(|desk: &mut Self, text| desk.write_letters(text)));
        field.blurred = Some(hears(|desk: &mut Self, ()| {
            desk.mark_state().letters = None
        }));
        let field = gugugaga_kit::element::field(field).name("mark letters");
        let name = written(&self.settings_view.about.about["displayName"]);
        // Others that would do as well.
        let mut taken = std::collections::HashSet::from([shown.to_uppercase()]);
        let color = present.map_or(theme.foreground, |it| it.color);
        let mut parts = vec![boxed(theme, field).width(110.0)];
        for _ in 0..3 {
            let letters = letters_of(&name, &taken);
            if clean(&letters).is_none() || !taken.insert(letters.clone()) {
                break;
            }
            let sign = Sign::Letters(letters.clone());
            let shown = drawn(theme, &Mark { sign, color }, None, 22.0);
            let name = format!("{} {letters}", self.say("用", "Use"));
            let choose = on(move |desk: &mut Self| desk.write_letters(letters.clone()));
            parts.push(self.mark_choice(&name, shown, false, choose));
        }
        row(parts).gap(8.0)
    }

    fn drawings_panel(&self, present: Option<&Mark>) -> Element {
        let theme = &self.theme;
        let color = present.map_or(theme.foreground, |it| it.color);
        let all = DRAWINGS.iter().map(|(id, name)| {
            let sign = Sign::Drawn((*id).into());
            let chosen = present.is_some_and(|it| it.sign == sign);
            let shown = drawn(theme, &Mark { sign, color }, None, 22.0);
            let choose = on(move |desk: &mut Self| {
                desk.set_mark(json!({ "type": "lucide", "name": id }));
            });
            self.mark_choice(self.say(name.0, name.1), shown, chosen, choose)
        });
        row(all).wrap().gap(4.0)
    }

    fn emoji_panel(&self, present: Option<&Mark>) -> Element {
        let theme = &self.theme;
        let chosen = match present.map(|it| &it.sign) {
            Some(Sign::Emoji(emoji)) => emoji.as_str(),
            _ => "",
        };
        let all = EMOJI.iter().map(|emoji| {
            let choose = on(move |desk: &mut Self| desk.write_emoji(emoji));
            let shown = words(*emoji, 17.0, theme.foreground);
            self.mark_choice(emoji, shown, *emoji == chosen, choose)
        });
        let hint = self.say("或者自己输入一个", "Or type one");
        let mut field = typed(theme, &self.settings_view.about.mark.emoji, hint);
        field.changed = Some(hears(|desk: &mut Self, text: String| {
            desk.write_emoji(&text)
        }));
        let field = gugugaga_kit::element::field(field).name("mark emoji");
        let more = on(|desk: &mut Self| {
            desk.tree.focus("mark emoji");
            if !desk.backend.background {
                gugugaga_kit::chrome::show_emoji();
            }
        });
        let more = button(theme, self.say("更多…", "More…"), Kind::Secondary, more);
        column([
            row(all).wrap().gap(4.0),
            row([boxed(theme, field).width(200.0), more]).gap(8.0),
        ])
        .gap(10.0)
    }

    fn picture_panel(&self, about: &Value) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.about.mark;
        let ask = |channel: &'static str, none: &'static str| {
            on(move |desk: &mut Self| desk.ask_for_mark(channel, json!({}), none))
        };
        let choose = self.say("选择图片…", "Choose a Picture…");
        let mut ways = vec![button(
            theme,
            choose,
            Kind::Secondary,
            ask("shell:pickRepoIconImage", ""),
        )];
        if about["connectionId"].is_null() {
            let none = self.say("项目里没有找到图标", "The project has no icon of its own");
            let title = self.say("从项目里找", "Find One in the Project");
            let find = ask("projectIcons:fromFiles", none);
            ways.push(button(theme, title, Kind::Secondary, find));
        }
        let remote = written(&about["gitRemoteIdentity"]["canonicalKey"]);
        if remote.contains("github") {
            let none = self.say("没有找到头像", "No picture was found");
            let title = self.say("用 GitHub 头像", "Use the GitHub Picture");
            let take = ask("projectIcons:fromGitHub", none);
            ways.push(button(theme, title, Kind::Secondary, take));
        }
        let hint = self.say("网站地址，如 example.com", "A website, such as example.com");
        let mut field = typed(theme, &own.website, hint);
        field.changed = Some(hears(|desk: &mut Self, text| {
            desk.mark_state().website = text
        }));
        field.key = Some(std::rc::Rc::new(|key| {
            let is_done = matches!(key, Key::Enter { .. });
            if is_done {
                crate::desk::enter(Self::take_website);
            }
            is_done
        }));
        let field = gugugaga_kit::element::field(field).name("mark website");
        let fetch = on(Self::take_website);
        let fetch = button(
            theme,
            self.say("用它的图标", "Use Its Icon"),
            Kind::Secondary,
            fetch,
        );
        let mut site = vec![boxed(theme, field).width(260.0), fetch];
        if own.busy {
            site.push(spinner(14.0));
        }
        if let Some(trouble) = &own.trouble {
            site.push(words(trouble, 12.5, theme.destructive).name("mark trouble"));
        }
        column([row(ways).wrap().gap(8.0), row(site).gap(8.0)]).gap(10.0)
    }

    fn take_website(&mut self) {
        let url = self.mark_state().website.trim().to_owned();
        if !url.is_empty() {
            let none = self.say("没有找到它的图标", "Its icon was not found");
            self.ask_for_mark("projectIcons:fromWebsite", json!({ "url": url }), none);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_only_emoji() {
        assert_eq!(emoji_in("🚀"), Some("🚀"));
        assert_eq!(emoji_in("🚀👩‍💻"), Some("👩‍💻"));
        assert_eq!(emoji_in("a ❤️"), Some("❤️"));
        assert_eq!(emoji_in("1️⃣"), Some("1️⃣"));
        for text in ["", "a1", "数据", "，。", "é"] {
            assert_eq!(emoji_in(text), None, "{text}");
        }
        for emoji in EMOJI {
            assert_eq!(emoji_in(emoji), Some(emoji));
        }
    }
}
