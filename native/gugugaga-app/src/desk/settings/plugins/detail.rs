//! All there is to know of one plugin: what it adds, where it comes from, and its colours to try on.

use gugugaga_kit::element::*;
use gugugaga_kit::theme::Rgba;
use serde_json::{json, Value};

use super::super::written;
use super::{kinds_of, Place};
use crate::desk::parts::*;
use crate::desk::Desk;

/// How many names of files are written out.
const NAMED: usize = 5;

impl Desk {
    pub(super) fn plugin_page(&self, key: &str) -> Vec<Element> {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let own = &self.settings_view.plugins;
        let of = |all: &[Value]| all.iter().find(|it| it["pluginKey"] == key).cloned();
        let (installed, offered) = (of(&own.installed), of(&own.offered));
        let Some(shown) = installed.clone().or(offered.clone()) else {
            let gone = if own.known {
                self.say("它已经不在了", "It is not there any more")
            } else {
                self.say("正在读取…", "Reading…")
            };
            return vec![words(gone, 13.0, quiet)];
        };
        let listing = offered.unwrap_or_default();
        let from = match shown["source"]["kind"].as_str() {
            Some("local-path") => self.say("来自文件夹", "from a folder").to_owned(),
            Some("git") if installed.is_some() => self.say("来自 Git", "from Git").into(),
            _ if shown["bundled"] == true => self.say("咕咕嘎嘎自带", "comes with the app").into(),
            _ => written(&listing["marketplaceName"]),
        };
        let publisher = key.split('.').next().unwrap_or_default();
        let version = written(&shown["version"]);
        let about: Vec<String> = [publisher.to_owned(), format!("v{version}"), from]
            .into_iter()
            .filter(|it| !it.is_empty() && it != "v")
            .collect();
        let controls = match &installed {
            Some(plugin) => self.installed_controls(plugin),
            None => self.offered_controls(&shown),
        };
        let mut parts = vec![row([
            words(about.join("  ·  "), 12.5, quiet).grow(),
            row(controls).gap(8.0),
        ])
        .gap(12.0)];
        let text = self.plugin_text(&shown, "description");
        if !text.is_empty() {
            parts.push(words(text, 13.5, theme.foreground).lines(12));
        }
        for error in [
            shown["error"].as_str(),
            own.failed.get(key).map(String::as_str),
        ]
        .into_iter()
        .flatten()
        {
            let said = self.plugin_trouble(error);
            parts.push(words(said, 12.5, theme.destructive).lines(6));
        }
        let is_on = installed.as_ref().is_some_and(|it| it["status"] == "idle");
        parts.extend(self.try_on_part(key, is_on, &listing));
        parts.extend(self.adds_part(&listing, &shown));
        parts.push(self.about_plugin(key, &shown, &listing));
        let news = written(&listing["changelog"]);
        if !news.is_empty() {
            let title = self.say("这个版本的变化", "What Is New");
            let news = words(news, 12.5, theme.foreground).lines(40);
            parts.push(self.settings_part(title, vec![column([news]).padding(14.0)]));
        }
        parts
    }

    /// Its colours, each to be used for light or for dark by itself.
    fn try_on_part(&self, key: &str, is_on: bool, listing: &Value) -> Option<Element> {
        let theme = &self.theme;
        let color = |it: &Value| it.as_str().and_then(Rgba::read);
        let swatch = |back: Option<Rgba>, front: Option<Rgba>| {
            let dot = row([]).size(10.0, 10.0).radius(5.0);
            let dot = dot.background(front.unwrap_or(theme.primary));
            let chip = row([dot]).justify(Align::Center).size(34.0, 24.0);
            chip.radius(6.0)
                .border(theme.border)
                .background(back.unwrap_or(theme.background))
        };
        let looks = self.looks_of(key);
        let mut rows = Vec::new();
        if is_on {
            for it in &looks.themes {
                let dark = it["base"] == "dark";
                let slot = if dark {
                    "pluginAppThemeDark"
                } else {
                    "pluginAppThemeLight"
                };
                let tokens = &it["tokens"];
                let sign = swatch(color(&tokens["--background"]), color(&tokens["--primary"]));
                rows.push(self.try_on_row(it, sign, slot, dark));
            }
            for it in &looks.shades {
                let colors = &it["terminal"];
                let sign = swatch(color(&colors["background"]), color(&colors["blue"]));
                for (slot, dark) in [("terminalThemeDark", true), ("terminalThemeLight", false)] {
                    if it["mode"] == if dark { "dark" } else { "light" } || it["mode"] == "unknown"
                    {
                        rows.push(self.try_on_row(it, sign.clone(), slot, dark));
                    }
                }
            }
            for it in &looks.icons {
                let sign = row([icon("doc", 14.0, theme.muted_foreground)]);
                let sign = sign.justify(Align::Center).size(34.0, 24.0);
                rows.push(self.try_on_row(it, sign, "pluginIconTheme", self.theme.dark));
            }
        } else {
            let all = listing["release"]["themePreview"].as_array();
            for it in all.into_iter().flatten() {
                let sign = swatch(color(&it["background"]), color(&it["accent"]));
                let about = if it["base"] == "dark" {
                    self.say("深色", "Dark")
                } else {
                    self.say("浅色", "Light")
                };
                let line = row([
                    sign,
                    words(written(&it["label"]), 13.0, theme.foreground).grow(),
                    words(about, 12.0, theme.muted_foreground),
                ]);
                rows.push(line.gap(10.0).pad(8.0, 14.0, 8.0, 14.0));
            }
        }
        (!rows.is_empty())
            .then(|| self.settings_part(self.say("配色和图标", "Colours and Icons"), rows))
    }

    fn try_on_row(&self, it: &Value, sign: Element, slot: &'static str, dark: bool) -> Element {
        let theme = &self.theme;
        let label = written(&it["label"]);
        let is_used = self.settings[slot] == it["id"];
        let what = match slot {
            "pluginIconTheme" => self.say("文件图标", "File Icons"),
            "terminalThemeDark" => self.say("终端 · 深色时", "Terminal · When Dark"),
            "terminalThemeLight" => self.say("终端 · 浅色时", "Terminal · When Light"),
            _ if dark => self.say("界面 · 深色时", "App · When Dark"),
            _ => self.say("界面 · 浅色时", "App · When Light"),
        };
        let control = if is_used {
            row([
                icon("checkmark", 11.0, theme.success),
                words(self.say("使用中", "In Use"), 12.0, theme.muted_foreground),
            ])
            .gap(5.0)
        } else {
            let mut updates = json!({ slot: it["id"] });
            if slot.starts_with("terminal") {
                let all = &self.settings_view.looks.shades;
                let other = if dark {
                    "terminalThemeLight"
                } else {
                    "terminalThemeDark"
                };
                let kept = [&it["id"], &self.settings[other]];
                let used = all.iter().filter(|it| kept.contains(&&it["id"]));
                let used = used.map(|it| json!({ "id": it["id"], "colors": it["terminal"] }));
                updates["terminalPluginPalettes"] = used.collect();
                if !dark {
                    updates["terminalUseSeparateLightTheme"] = json!(true);
                }
            }
            let name = label.clone();
            let wear = on(move |desk: &mut Self| desk.wear_updates(updates.clone(), &name));
            let title = self.say("用它", "Use It");
            button(theme, title, Kind::Secondary, wear)
                .height(26.0)
                .name(format!("wear {label} {slot}"))
        };
        row([
            sign,
            column([
                words(&label, 13.0, theme.foreground),
                words(what, 11.5, theme.muted_foreground),
            ])
            .gap(1.0)
            .grow(),
            control,
        ])
        .gap(10.0)
        .pad(8.0, 14.0, 8.0, 14.0)
    }

    /// What it brings, one by one.
    fn adds_part(&self, listing: &Value, shown: &Value) -> Option<Element> {
        let theme = &self.theme;
        let all = listing["release"]["contributes"].as_array();
        let all: Vec<&Value> = all.into_iter().flatten().collect();
        let mut rows = Vec::new();
        let line = |sign: &str, name: String, what: String| {
            row([
                icon(sign, 13.0, theme.muted_foreground),
                words(name, 13.0, theme.foreground).shrink(),
                words(what, 12.0, theme.muted_foreground).grow(),
            ])
            .gap(9.0)
            .pad(8.0, 14.0, 8.0, 14.0)
        };
        for it in all {
            let (sign, what) = match it["kind"].as_str() {
                Some("syntaxes") => {
                    let detail = written(&it["detail"]);
                    if detail.is_empty() {
                        // Only others need it.
                        continue;
                    }
                    let types: Vec<&str> = detail
                        .split([',', ' '])
                        .filter(|it| !it.is_empty())
                        .collect();
                    let mut named = types[..types.len().min(NAMED)].join(" ");
                    if types.len() > NAMED {
                        named += &format!(" +{}", types.len() - NAMED);
                    }
                    (
                        "chevron.left.forwardslash.chevron.right",
                        format!("{} {named}", self.say("语法高亮", "Syntax")),
                    )
                }
                // These are listed above, with their colours.
                Some("themes" | "terminalThemes" | "iconThemes") => continue,
                Some("fonts") => (
                    "textformat",
                    self.say("字体，咕咕嘎嘎里用不到", "A font, of no use here")
                        .into(),
                ),
                Some("newFiles") => (
                    "doc.badge.plus",
                    self.say(
                        "新建文件的模板，咕咕嘎嘎里用不到",
                        "A template for files, of no use here",
                    )
                    .into(),
                ),
                _ => ("puzzlepiece", String::new()),
            };
            rows.push(line(sign, written(&it["name"]), what));
        }
        let types = kinds_of(shown);
        if rows.is_empty() && types == ["syntax"] {
            return None;
        }
        (!rows.is_empty()).then(|| self.settings_part(self.say("里面有", "What Is in It"), rows))
    }

    fn about_plugin(&self, key: &str, shown: &Value, listing: &Value) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let either = |name: &str| {
            let own = written(&shown[name]);
            if own.is_empty() {
                written(&listing[name])
            } else {
                own
            }
        };
        let update = shown["update"]["version"].as_str().unwrap_or_default();
        let needs = written(&listing["release"]["minimumGugugaga"]);
        let updated = written(&listing["updatedAt"]);
        let updated = updated.split('T').next().unwrap_or_default().to_owned();
        let facts = [
            (self.say("版本", "Version"), written(&shown["version"])),
            (self.say("最新", "Latest"), update.to_owned()),
            (
                self.say("上一个版本", "Previous"),
                written(&shown["rollbackVersion"]),
            ),
            (self.say("更新于", "Updated"), updated),
            (
                self.say("需要", "Requires"),
                if needs.is_empty() {
                    needs
                } else {
                    format!("{} {needs}", self.say("咕咕嘎嘎", "GuguGaga"))
                },
            ),
            (self.say("许可证", "License"), either("license")),
            (self.say("编号", "ID"), key.to_owned()),
        ];
        let facts = facts.into_iter().filter(|it| !it.1.is_empty());
        let mut rows: Vec<Element> = facts
            .map(|(name, value)| {
                row([
                    words(name, 12.5, quiet).width(96.0),
                    words(value, 12.5, theme.foreground).grow(),
                ])
                .pad(8.0, 14.0, 8.0, 14.0)
            })
            .collect();
        let address = [
            either("repository"),
            written(&listing["source"]["url"]),
            either("homepage"),
        ];
        // Only pages of a repository or the web are opened, whatever its author wrote.
        let address = address.into_iter().find(|it| it.starts_with("https://"));
        if let Some(address) = address {
            let own = address.clone();
            let open = on(move |desk: &mut Self| desk.open_url(&own));
            rows.push(
                row([
                    words(self.say("仓库", "Repository"), 12.5, quiet).width(96.0),
                    words(&address, 12.5, theme.info).grow(),
                ])
                .name("repository of the plugin")
                .pad(8.0, 14.0, 8.0, 14.0)
                .hover(theme.accent)
                .on_click(open),
            );
        }
        self.settings_part(self.say("信息", "About"), rows)
    }

    pub(super) fn open_plugin_place(&mut self, place: Place) {
        let own = &mut self.settings_view.plugins;
        if own.open.last() != Some(&place) {
            own.open.push(place);
        }
    }
}
