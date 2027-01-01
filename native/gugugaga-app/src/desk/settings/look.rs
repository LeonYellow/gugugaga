//! Colours: those of the interface, of code and of terminals, our own and those plugins bring, and
//! pictures for files.

use gugugaga_kit::element::*;
use gugugaga_kit::ink::{Ink, Tint};
use gugugaga_kit::menu::Item;
use gugugaga_kit::theme::{Palette, Rgb, Rgba, Theme};
use serde_json::{json, Value};
use std::sync::OnceLock;

use super::{written, Page};
use crate::desk::parts::*;
use crate::desk::Desk;

/// What plugins offer. Read when somebody wants to choose, or has chosen one of them.
#[derive(Default)]
pub struct Looks {
    pub(super) themes: Vec<Value>,
    pub(super) shades: Vec<Value>,
    pub(super) icons: Vec<Value>,
}

/// The names of a terminal's colours, in the order our own list has them.
const NAMES: [&str; 20] = [
    "foreground",
    "background",
    "cursor",
    "selectionBackground",
    "black",
    "red",
    "green",
    "yellow",
    "blue",
    "magenta",
    "cyan",
    "white",
    "brightBlack",
    "brightRed",
    "brightGreen",
    "brightYellow",
    "brightBlue",
    "brightMagenta",
    "brightCyan",
    "brightWhite",
];

/// The colour schemes that come with the app.
fn own_palettes() -> &'static serde_json::Map<String, Value> {
    static ALL: OnceLock<serde_json::Map<String, Value>> = OnceLock::new();
    ALL.get_or_init(|| serde_json::from_str(include_str!("palettes.json")).unwrap_or_default())
}

pub(super) fn own_palette(name: &str) -> Option<Palette> {
    let colors: Vec<&str> = own_palettes().get(name)?.as_str()?.split(' ').collect();
    Some(Palette::dark().with(|wanted| {
        let at = NAMES.iter().position(|it| *it == wanted)?;
        Rgb::read(&format!("#{}", colors.get(at)?))
    }))
}

/// The colours a theme has for code.
fn tints(theme: &Value) -> Vec<Tint> {
    let rules = theme["tokenColors"].as_array().into_iter().flatten();
    let tint = |rule: &Value| {
        let names = match &rule["scope"] {
            Value::Array(all) => all.iter().map(written).collect::<Vec<_>>().join(","),
            one => written(one),
        };
        let settings = &rule["settings"];
        Tint {
            names,
            color: settings["foreground"].as_str().and_then(Rgba::read),
            style: settings["fontStyle"].as_str().map(Into::into),
        }
    };
    rules.map(tint).collect()
}

/// Those of VS Code, for everything a theme says nothing of.
fn own_tints(dark: bool) -> &'static [Tint] {
    macro_rules! read {
        ($name:literal) => {{
            static TINTS: OnceLock<Vec<Tint>> = OnceLock::new();
            TINTS.get_or_init(|| {
                let theme = include_str!(concat!(
                    "../../../../../resources/plugins/launch/",
                    "leonyellow.gugugaga-vscode-default-themes/themes/",
                    $name
                ));
                tints(&serde_json::from_str(theme).unwrap_or_default())
            })
        }};
    }
    if dark {
        read!("vs-code-dark.json")
    } else {
        read!("vs-code-light.json")
    }
}

impl Looks {
    fn theme(&self, id: &str) -> Option<&Value> {
        self.themes.iter().find(|it| it["id"] == id)
    }

    fn palette(&self, name: &str) -> Option<Palette> {
        let own = || own_palette(name);
        let found = self.shades.iter().find(|it| it["id"] == name);
        let theirs =
            |it: &Value| Palette::dark().with(|name| Rgb::read(it["terminal"][name].as_str()?));
        found.map(theirs).or_else(own)
    }
}

/// The settings that hold what was chosen for one of both.
const fn names(dark: bool) -> (&'static str, &'static str, &'static str) {
    if dark {
        (
            "pluginAppThemeDark",
            "terminalThemeDark",
            "Ghostty Default Style Dark",
        )
    } else {
        (
            "pluginAppThemeLight",
            "terminalThemeLight",
            "Builtin Tango Light",
        )
    }
}

impl Desk {
    /// The colours for light or dark, as the user chose them.
    pub(in crate::desk) fn chosen_theme(&self, dark: bool) -> Theme {
        let looks = &self.settings_view.looks;
        let (theme, shades, usual) = names(dark);
        let mut made = if dark { Theme::dark() } else { Theme::light() };
        let chosen = self.settings[theme].as_str().and_then(|it| looks.theme(it));
        if let Some(chosen) = chosen {
            let tokens = &chosen["tokens"];
            made = made.with(|name| Rgba::read(tokens[name].as_str()?));
        }
        let theirs = chosen.map(tints).filter(|it| !it.is_empty());
        let keeps_own = theirs.is_none();
        let tints = theirs.unwrap_or_else(|| own_tints(dark).to_vec());
        made.ink = Ink::new(dark, made.editor.rgb, tints, keeps_own);
        let shades = self.settings[shades].as_str().unwrap_or(usual);
        let shades = looks.palette(shades).or_else(|| own_palette(usual));
        made.terminal = shades.unwrap_or(made.terminal);
        made
    }

    /// Reads what plugins offer, if that decides what the app looks like.
    pub(in crate::desk) fn need_looks(&mut self) {
        let is_theirs = |it: &str| {
            self.settings[it]
                .as_str()
                .is_some_and(|it| it.starts_with("plugin:"))
        };
        let wanted = [true, false].map(names);
        if wanted.iter().any(|it| is_theirs(it.0) || is_theirs(it.1)) {
            self.load_looks();
        }
    }

    pub(super) fn load_looks(&mut self) {
        self.client.ask("plugins:listThemes", vec![], |desk, all| {
            desk.settings_view.looks.themes = list(all);
            desk.restyle();
        });
        self.client
            .ask("plugins:listIconThemes", vec![], |desk, all| {
                desk.settings_view.looks.icons = list(all);
            });
        let shades = "plugins:listTerminalThemes";
        self.client.ask(shades, vec![], |desk, all| {
            desk.settings_view.looks.shades = list(all);
            desk.restyle();
        });
    }

    /// Reads what plugins offer anew, and then goes on.
    pub(super) fn read_looks(&mut self, go_on: impl FnOnce(&mut Self) + Send + 'static) {
        self.client.ask("plugins:listThemes", vec![], |desk, all| {
            desk.settings_view.looks.themes = list(all);
            let shades = "plugins:listTerminalThemes";
            desk.client.ask(shades, vec![], |desk, all| {
                desk.settings_view.looks.shades = list(all);
                let icons = "plugins:listIconThemes";
                desk.client.ask(icons, vec![], |desk, all| {
                    desk.settings_view.looks.icons = list(all);
                    desk.restyle();
                    go_on(desk);
                });
            });
        });
    }

    pub(super) fn theme_part(&self) -> Element {
        let row = |dark: bool, title: &'static str| {
            let key = names(dark).0;
            let base = if dark { "dark" } else { "light" };
            let chosen = written(&self.settings[key]);
            let looks = &self.settings_view.looks;
            let usual = self.say("自带的", "Our Own");
            let shown = looks.theme(&chosen).and_then(|it| it["label"].as_str());
            let shown = words(shown.unwrap_or(usual), 12.5, self.theme.foreground).shrink();
            let items = menu(move |desk| {
                let chosen = written(&desk.settings[key]);
                let one = |title: &str, value: Value, checked: bool| -> Item {
                    let choose = item(title, move |desk| {
                        desk.set_setting(key, value.clone());
                    });
                    choose.checked(checked).into()
                };
                let usual = desk.say("自带的", "Our Own");
                let mut items = vec![one(usual, Value::Null, chosen.is_empty())];
                let themes = desk.settings_view.looks.themes.iter();
                let themes = themes.filter(|it| it["base"] == base);
                items.extend(themes.map(|it| {
                    let title = it["label"].as_str().unwrap_or("?");
                    one(title, it["id"].clone(), it["id"] == chosen.as_str())
                }));
                items.extend([Item::Line, desk.more_themes()]);
                items
            });
            self.settings_row(
                title,
                "",
                vec![chooser(&self.theme, title, vec![shown], items)],
            )
        };
        let rows = vec![
            row(false, self.say("浅色时的主题", "Theme When Light")),
            row(true, self.say("深色时的主题", "Theme When Dark")),
            self.file_icons_row(),
        ];
        self.settings_part(self.say("主题", "Themes"), rows)
    }

    fn file_icons_row(&self) -> Element {
        const KEY: &str = "pluginIconTheme";
        let title = self.say("文件图标", "File Icons");
        let all = &self.settings_view.looks.icons;
        let chosen = all.iter().find(|it| it["id"] == self.settings[KEY]);
        let usual = self.say("自带的", "Our Own");
        let shown = chosen.and_then(|it| it["label"].as_str()).unwrap_or(usual);
        let shown = words(shown, 12.5, self.theme.foreground).shrink();
        let items = menu(|desk| {
            let one = |title: &str, value: &Value| -> Item {
                let checked = desk.settings[KEY] == *value;
                let value = value.clone();
                let choose = item(title, move |desk| desk.set_setting(KEY, value.clone()));
                choose.checked(checked).into()
            };
            let mut items = vec![one(desk.say("自带的", "Our Own"), &Value::Null)];
            let all = desk.settings_view.looks.icons.iter();
            items.extend(all.map(|it| one(it["label"].as_str().unwrap_or("?"), &it["id"])));
            items.extend([Item::Line, desk.more_themes()]);
            items
        });
        let samples = ["src", "main.rs", "app.ts", "README.md", "logo.png"];
        let samples = samples.iter().enumerate().map(|(at, it)| match at {
            0 => self.icons.folder(&self.theme, it, false, 13.0),
            _ => self.icons.file(&self.theme, it, 13.0),
        });
        let samples = row(samples).gap(6.0).name("sample icons");
        let choose = chooser(&self.theme, title, vec![shown], items);
        self.settings_row(title, "", vec![samples, choose])
    }

    fn more_themes(&self) -> Item {
        let title = self.say("更多，在插件里…", "More, Among the Plugins…");
        item(title, |desk| desk.show_settings(Page::Plugins)).into()
    }

    pub(super) fn terminal_theme_part(&self) -> Element {
        let row = |dark: bool, title: &'static str| {
            let (_, key, usual) = names(dark);
            let chosen = self.settings[key].as_str().unwrap_or(usual).to_owned();
            let theirs = self.settings_view.looks.shades.iter();
            let theirs = theirs.clone().find(|it| it["id"] == chosen.as_str());
            let shown = theirs
                .and_then(|it| it["label"].as_str())
                .unwrap_or(&chosen);
            let shown = words(shown, 12.5, self.theme.foreground).shrink();
            let items = menu(move |desk| {
                let chosen = desk.settings[key].as_str().unwrap_or(usual);
                let one = |title: &str, id: &str| -> Item {
                    let chosen_id = id.to_owned();
                    let choose = item(title, move |desk| {
                        let other_key = names(!dark).1;
                        let other_id = desk.settings[other_key].as_str().unwrap_or_default();
                        let used: Vec<Value> = desk
                            .settings_view
                            .looks
                            .shades
                            .iter()
                            .filter(|s| {
                                let sid = s["id"].as_str().unwrap_or_default();
                                sid == chosen_id || sid == other_id
                            })
                            .cloned()
                            .collect();
                        desk.change_settings(json!({
                            key: chosen_id,
                            "terminalPluginPalettes": used,
                        }));
                    });
                    choose.checked(id == chosen).into()
                };
                let mut items: Vec<Item> = own_palettes().keys().map(|it| one(it, it)).collect();
                let theirs = &desk.settings_view.looks.shades;
                if !theirs.is_empty() {
                    items.push(Item::Line);
                    items.extend(theirs.iter().map(|it| {
                        let title = it["label"].as_str().unwrap_or("?");
                        one(title, it["id"].as_str().unwrap_or_default())
                    }));
                }
                items.extend([Item::Line, desk.more_themes()]);
                items
            });
            let choose = chooser(&self.theme, title, vec![shown], items);
            let palette = self.chosen_theme(dark).terminal;
            let sample = sample(&palette).name(format!("sample {title}"));
            self.settings_row(title, "", vec![sample, choose])
        };
        let rows = vec![
            row(true, self.say("深色时的配色", "Colours When Dark")),
            row(false, self.say("浅色时的配色", "Colours When Light")),
        ];
        self.settings_part(self.say("配色", "Colours"), rows)
    }
}

/// What a palette looks like, on a small piece of screen.
pub(super) fn sample(palette: &Palette) -> Element {
    let solid = |rgb: Rgb| Rgba { rgb, alpha: 1.0 };
    let dot = |rgb: &Rgb| row([]).size(9.0, 9.0).radius(4.5).background(solid(*rgb));
    let mut parts = vec![words("❯ ls", 11.5, solid(palette.foreground)).mono()];
    parts.extend(palette.ansi[1..7].iter().map(dot));
    row(parts)
        .gap(4.0)
        .height(24.0)
        .pad_x(8.0)
        .radius(6.0)
        .background(solid(palette.background))
}

fn list(all: Result<Value, String>) -> Vec<Value> {
    all.unwrap_or_default()
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_every_palette_whole() {
        for name in own_palettes().keys() {
            let colors = own_palettes()[name].as_str().unwrap().split(' ');
            let whole = colors.filter(|it| Rgb::read(&format!("#{it}")).is_some());
            assert!(whole.count() >= 18, "{name}");
        }
        for dark in [true, false] {
            assert!(own_palette(names(dark).2).is_some());
        }
        for dark in [true, false] {
            assert!(own_tints(dark).len() > 20);
            assert!(own_tints(dark).iter().all(|it| !it.names.is_empty()));
        }
        let dark = own_palette("Ghostty Default Style Dark").unwrap();
        assert_eq!(dark.background, Rgb::hex(0x282c34));
        assert_eq!(dark.ansi[15], Rgb::hex(0xeaeaea));
        assert!(own_palette("no such").is_none());
    }
}
