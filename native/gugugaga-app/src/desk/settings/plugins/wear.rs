//! Using what a plugin brings: its colours for light and dark, those of its terminals, and its icons.
//! Whatever was used before comes back with one click.

use gugugaga_kit::element::*;
use serde_json::{json, Map, Value};

use super::super::written;
use crate::desk::parts::*;
use crate::desk::Desk;

/// All settings that say what the app looks like.
const KEPT: [&str; 10] = [
    "theme",
    "pluginAppThemeLight",
    "pluginAppThemeDark",
    "pluginIconTheme",
    "terminalThemeDark",
    "terminalThemeLight",
    "terminalUseSeparateLightTheme",
    "terminalColorOverrides",
    "terminalColorOverridesLight",
    "terminalPluginPalettes",
];

/// What one plugin brings.
pub struct Looks<'a> {
    pub themes: Vec<&'a Value>,
    pub shades: Vec<&'a Value>,
    pub icons: Vec<&'a Value>,
}

/// How much of a plugin is in use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Worn {
    No,
    Yes,
    /// Only for dark, or only for light.
    When {
        dark: bool,
    },
}

impl Looks<'_> {
    fn is_empty(&self) -> bool {
        self.themes.is_empty() && self.shades.is_empty() && self.icons.is_empty()
    }

    fn worn(&self, settings: &Value) -> Worn {
        let has = |all: &[&Value], key: &str| {
            settings[key].is_string() && all.iter().any(|it| it["id"] == settings[key])
        };
        let (mut dark, mut light) = (
            has(&self.themes, "pluginAppThemeDark"),
            has(&self.themes, "pluginAppThemeLight"),
        );
        if self.themes.is_empty() {
            dark = has(&self.shades, "terminalThemeDark");
            light = has(&self.shades, "terminalThemeLight");
        }
        match (dark, light, has(&self.icons, "pluginIconTheme")) {
            (true, false, false) => Worn::When { dark: true },
            (false, true, false) => Worn::When { dark: false },
            (false, false, false) => Worn::No,
            _ => Worn::Yes,
        }
    }

    /// The settings that put it on, and what it is called. A theme that is only for dark makes the app
    /// dark, or else nobody would see it.
    fn outfit(&self, now_dark: bool, all: &[Value], settings: &Value) -> Option<(Value, String)> {
        if self.is_empty() {
            return None;
        }
        let first = |of: &[&Value], key: &str, value: &str| {
            of.iter()
                .find(|it| it[key] == value)
                .map(|it| (*it).clone())
        };
        let themes = [
            first(&self.themes, "base", "light"),
            first(&self.themes, "base", "dark"),
        ];
        let dark = match &themes {
            [Some(_), None] => false,
            [None, Some(_)] => true,
            _ => now_dark,
        };
        let mut updates = Map::new();
        for (theme, key) in themes
            .iter()
            .zip(["pluginAppThemeLight", "pluginAppThemeDark"])
        {
            if let Some(theme) = theme {
                updates.insert(key.into(), theme["id"].clone());
            }
        }
        if dark != now_dark {
            updates.insert("theme".into(), json!(if dark { "dark" } else { "light" }));
        }
        let is_light = |it: &&&Value| written(&it["label"]).to_lowercase().contains("light");
        let icons = self.icons.iter().find(|it| is_light(it) != dark);
        let icons = icons.or(self.icons.first());
        if let Some(icons) = icons {
            updates.insert("pluginIconTheme".into(), icons["id"].clone());
        }
        let shades: Vec<Value> = ["light", "dark"]
            .iter()
            .filter_map(|it| first(&self.shades, "mode", it))
            .collect();
        let shades = if shades.is_empty() {
            let any = self.shades.iter().take(1);
            any.map(|it| (*it).clone()).collect()
        } else {
            shades
        };
        for it in &shades {
            // A single one for the other mode is meant for what the user sees, or it would not show.
            let is_other = it["mode"] != if dark { "dark" } else { "light" };
            let to_dark = if shades.len() == 1 && is_other {
                dark
            } else {
                it["mode"] == "dark"
            };
            let (slot, own) = if to_dark {
                ("terminalThemeDark", "terminalColorOverrides")
            } else {
                updates.insert("terminalUseSeparateLightTheme".into(), json!(true));
                ("terminalThemeLight", "terminalColorOverridesLight")
            };
            updates.insert(slot.into(), it["id"].clone());
            if settings[own].as_object().is_some_and(|it| !it.is_empty()) {
                updates.insert(own.into(), Value::Null);
            }
        }
        if !shades.is_empty() {
            let slots = ["terminalThemeDark", "terminalThemeLight"];
            let chosen = slots.map(|it| updates.get(it).unwrap_or(&settings[it]).clone());
            let used = all.iter().filter(|it| chosen.contains(&it["id"]));
            let used = used.map(|it| json!({ "id": it["id"], "colors": it["terminal"] }));
            updates.insert("terminalPluginPalettes".into(), used.collect());
        }
        let shown = if dark { &themes[1] } else { &themes[0] };
        let named = shown.as_ref().or(icons.copied()).or(shades.first());
        let label = named.map(|it| written(&it["label"])).unwrap_or_default();
        Some((Value::Object(updates), label))
    }
}

impl Desk {
    pub(super) fn looks_of(&self, plugin: &str) -> Looks<'_> {
        let looks = &self.settings_view.looks;
        fn theirs<'a>(all: &'a [Value], plugin: &str) -> Vec<&'a Value> {
            let own = all.iter().filter(|it| it["pluginKey"] == plugin);
            own.collect()
        }
        Looks {
            themes: theirs(&looks.themes, plugin),
            shades: theirs(&looks.shades, plugin),
            icons: theirs(&looks.icons, plugin),
        }
    }

    /// Puts on what a plugin brings, once that is known. Says so, or else what there is to do with it.
    pub(super) fn wear(&mut self, plugin: &str) {
        let own = plugin.to_owned();
        self.read_looks(move |desk| desk.put_on(&own));
    }

    fn put_on(&mut self, plugin: &str) {
        let all = &self.settings_view.looks.shades;
        let made = self
            .looks_of(plugin)
            .outfit(self.theme.dark, all, &self.settings);
        let Some((updates, label)) = made else {
            return;
        };
        self.wear_updates(updates, &label);
    }

    /// Changes what the app looks like, with a way back.
    pub(super) fn wear_updates(&mut self, updates: Value, label: &str) {
        let before: Map<String, Value> = KEPT
            .iter()
            .filter(|it| updates.get(**it).is_some())
            .map(|it| ((*it).to_owned(), self.settings[*it].clone()))
            .collect();
        let before = Value::Object(before);
        self.change_settings(updates);
        let said = if self.chinese {
            format!("正在使用“{label}”")
        } else {
            format!("Now using “{label}”")
        };
        let back = on(move |desk: &mut Self| desk.change_settings(before.clone()));
        let title = self.say("换回去", "Switch Back");
        self.tell(said, Some((title.into(), back)));
    }

    /// Says that a plugin is in use, or offers to use it.
    pub(super) fn wear_control(&self, plugin: &str, name: &str) -> Option<Element> {
        let looks = self.looks_of(plugin);
        if looks.is_empty() {
            return None;
        }
        let theme = &self.theme;
        let said = match looks.worn(&self.settings) {
            Worn::No => {
                let own = plugin.to_owned();
                let title = self.say("使用", "Use");
                let wear = on(move |desk: &mut Self| desk.wear(&own));
                let use_it = button(theme, title, Kind::Secondary, wear);
                return Some(use_it.name(format!("{title} {name}")).height(28.0));
            }
            Worn::Yes => self.say("使用中", "In Use"),
            Worn::When { dark: true } => self.say("使用中 · 深色", "In Use · Dark"),
            Worn::When { dark: false } => self.say("使用中 · 浅色", "In Use · Light"),
        };
        let shown = row([
            icon("circle.fill", 7.0, theme.success),
            words(said, 12.0, theme.muted_foreground),
        ]);
        Some(shown.gap(5.0).name(format!("in use {name}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(id: &str, base: &str) -> Value {
        json!({ "id": id, "base": base, "label": id })
    }

    fn shade(id: &str, mode: &str) -> Value {
        json!({ "id": id, "mode": mode, "label": id, "terminal": { "background": "#000" } })
    }

    #[test]
    fn puts_on_what_there_is() {
        let settings = json!({ "terminalColorOverrides": { "red": "#f00" } });
        // Only for dark, so the app turns dark.
        let (dark, night) = (theme("d", "dark"), shade("n", "dark"));
        let looks = Looks {
            themes: vec![&dark],
            shades: vec![&night],
            icons: vec![],
        };
        let all = [night.clone(), shade("other", "dark")];
        let (updates, label) = looks.outfit(false, &all, &settings).unwrap();
        assert_eq!(label, "d");
        assert_eq!(updates["theme"], "dark");
        assert_eq!(updates["pluginAppThemeDark"], "d");
        assert!(updates.get("pluginAppThemeLight").is_none());
        assert_eq!(updates["terminalThemeDark"], "n");
        assert_eq!(updates["terminalColorOverrides"], Value::Null);
        assert_eq!(
            updates["terminalPluginPalettes"].as_array().unwrap().len(),
            1
        );
        // For both, and the terminal only has a dark one: it goes where the user sees it.
        let light = theme("l", "light");
        let looks = Looks {
            themes: vec![&dark, &light],
            shades: vec![&night],
            icons: vec![],
        };
        let (updates, label) = looks.outfit(false, &all, &json!({})).unwrap();
        assert_eq!((label.as_str(), updates.get("theme")), ("l", None));
        assert_eq!(updates["terminalThemeLight"], "n");
        assert_eq!(updates["terminalUseSeparateLightTheme"], true);
        // Nothing to look at.
        let looks = Looks {
            themes: vec![],
            shades: vec![],
            icons: vec![],
        };
        assert!(looks.outfit(false, &[], &json!({})).is_none());
    }

    #[test]
    fn knows_what_is_in_use() {
        let (dark, light) = (theme("d", "dark"), theme("l", "light"));
        let looks = Looks {
            themes: vec![&dark, &light],
            shades: vec![],
            icons: vec![],
        };
        assert_eq!(looks.worn(&json!({ "pluginAppThemeDark": "x" })), Worn::No);
        assert_eq!(
            looks.worn(&json!({ "pluginAppThemeDark": "d" })),
            Worn::When { dark: true }
        );
        let both = json!({ "pluginAppThemeDark": "d", "pluginAppThemeLight": "l" });
        assert_eq!(looks.worn(&both), Worn::Yes);
    }

    #[test]
    fn takes_the_icons_that_fit() {
        let icons = [
            json!({ "id": "a", "label": "Paper Light" }),
            json!({ "id": "b", "label": "Paper" }),
        ];
        let looks = Looks {
            themes: vec![],
            shades: vec![],
            icons: icons.iter().collect(),
        };
        for (dark, id) in [(true, "b"), (false, "a")] {
            let (updates, _) = looks.outfit(dark, &[], &json!({})).unwrap();
            assert_eq!(updates["pluginIconTheme"], id);
        }
    }
}
