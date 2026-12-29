//! The lists plugins come from: our own, and Git repositories the user added.

use gugugaga_kit::element::*;
use serde_json::{json, Value};
use std::rc::Rc;

use super::super::written;
use crate::desk::parts::*;
use crate::desk::Desk;

/// What is typed for a new list, and what is being done.
#[derive(Default)]
pub struct Lists {
    address: String,
    at: String,
    busy: bool,
    error: Option<String>,
}

impl Desk {
    fn change_lists(&mut self, channel: &'static str, request: Value) {
        let own = &mut self.settings_view.plugins.writes;
        if std::mem::replace(&mut own.busy, true) {
            return;
        }
        own.error = None;
        self.client.ask(channel, vec![request], move |desk, told| {
            let error = told.err().map(|it| desk.plugin_trouble(&it));
            let own = &mut desk.settings_view.plugins.writes;
            own.busy = false;
            if error.is_none() && channel == "plugins:addMarketplace" {
                (own.address, own.at) = (String::new(), String::new());
            }
            own.error = error;
            desk.load_plugins();
        });
    }

    fn add_list(&mut self) {
        let own = &mut self.settings_view.plugins.writes;
        let (url, at) = (own.address.trim().to_owned(), own.at.trim().to_owned());
        if !url.is_empty() {
            let request = json!({ "url": url, "ref": at });
            self.change_lists("plugins:addMarketplace", request);
        }
    }

    /// Reads all lists again.
    pub(super) fn refresh_lists(&mut self) {
        self.change_lists("plugins:refreshMarketplaces", json!({}));
    }

    /// What is wrong with a list, if anything.
    fn trouble_of_list(&self, list: &Value) -> Option<String> {
        if list["stale"] != true {
            return None;
        }
        let error = written(&list["error"]);
        let about = if list["marketplace"].is_null() {
            self.say("读不到它", "It cannot be read")
        } else {
            self.say(
                "没能刷新，看到的可能是旧的",
                "It could not be refreshed, so this may be old",
            )
        };
        Some(if error.is_empty() {
            about.into()
        } else {
            format!(
                "{about}{}{}",
                self.say("：", ": "),
                self.plugin_trouble(&error)
            )
        })
    }

    fn name_of_list(&self, list: &Value) -> String {
        let name = list["marketplace"]["name"].as_str();
        written(&json!(name.or(list["source"]["url"].as_str())))
    }

    /// Above the plugins, as some may be missing or old.
    pub(super) fn list_troubles(&self) -> Vec<Element> {
        let theme = &self.theme;
        let lists = self.settings_view.plugins.lists.iter();
        let troubles = lists.filter_map(|it| Some((it, self.trouble_of_list(it)?)));
        troubles
            .map(|(list, trouble)| {
                let id = list["id"].clone();
                let again = on(move |desk: &mut Self| {
                    let request = json!({ "sourceId": id });
                    desk.change_lists("plugins:refreshMarketplaces", request);
                });
                let title = self.say("重试", "Try Again");
                row([
                    icon("exclamationmark.triangle", 13.0, theme.warning),
                    words(
                        format!("{}  {trouble}", self.name_of_list(list)),
                        12.5,
                        theme.foreground,
                    )
                    .lines(3)
                    .grow(),
                    button(theme, title, Kind::Secondary, again).height(26.0),
                ])
                .gap(8.0)
                .name("list in trouble")
            })
            .collect()
    }

    pub(super) fn lists_page(&self) -> Vec<Element> {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let own = &self.settings_view.plugins;
        let writes = &own.writes;
        let rows = own.lists.iter().map(|list| {
            let is_ours = list["official"] == true;
            let source = &list["source"];
            let at = written(&source["ref"]);
            let mut about = vec![if at.is_empty() || is_ours {
                written(&source["url"])
            } else {
                format!("{}#{at}", written(&source["url"]))
            }];
            let commit: String = written(&list["marketplace"]["resolvedCommit"]);
            if !is_ours && commit.len() > 10 {
                about.push(format!(
                    "{} {}",
                    self.say("停在提交", "At commit"),
                    &commit[..10]
                ));
            }
            let id = list["id"].clone();
            let mut controls = Vec::new();
            if !is_ours {
                let own = id.clone();
                let again = on(move |desk: &mut Self| {
                    let request = json!({ "sourceId": own });
                    desk.change_lists("plugins:refreshMarketplaces", request);
                });
                let hint = self.say("刷新", "Refresh");
                controls.push(symbol(theme, "arrow.clockwise", hint, again));
                let remove = on(move |desk: &mut Self| {
                    let request = json!({ "sourceId": id });
                    desk.change_lists("plugins:removeMarketplace", request);
                });
                let hint = self.say("移除", "Remove");
                controls.push(symbol(theme, "trash", hint, remove));
            }
            let name = self.name_of_list(list);
            let name = if is_ours {
                format!("{name}  {}", self.say("咕咕嘎嘎自带", "Ours"))
            } else {
                name
            };
            let mut said = vec![
                words(&name, 13.0, theme.foreground).lines(2),
                words(about.join("\n"), 11.5, quiet).mono().lines(4),
            ];
            if let Some(trouble) = self.trouble_of_list(list) {
                said.push(words(trouble, 12.0, theme.destructive).lines(4));
            }
            row([column(said).gap(3.0).grow(), row(controls).gap(4.0)])
                .name(format!("list {name}"))
                .gap(16.0)
                .pad(9.0, 14.0, 9.0, 14.0)
        });
        let text = |name: &'static str, shown: &str, hint: &str, change: fn(&mut Lists, String)| {
            let mut text = typed(theme, shown, hint);
            text.enabled = !writes.busy;
            text.changed = Some(hears(move |desk: &mut Self, text| {
                change(&mut desk.settings_view.plugins.writes, text);
            }));
            text.key = Some(Rc::new(|key| {
                let is_enter = matches!(key, Key::Enter { .. });
                if is_enter {
                    crate::desk::enter(Self::add_list);
                }
                is_enter
            }));
            boxed(theme, field(text).name(name))
        };
        let address = text(
            "address of the list",
            &writes.address,
            "https://github.com/team/plugins",
            |own, text| own.address = text,
        );
        let hint = self.say("分支或标签，可以不填", "Branch or tag, optional");
        let at = text("version of the list", &writes.at, hint, |own, text| {
            own.at = text;
        });
        let add = button(
            theme,
            self.say("添加目录", "Add List"),
            Kind::Secondary,
            on(Self::add_list),
        );
        let mut line = vec![address.grow(), at.width(170.0)];
        if writes.busy {
            line.push(spinner(14.0));
        }
        line.push(add);
        let mut parts = vec![
            words(
                self.say(
                    "目录是一个 Git 仓库，里面的 gugugaga-catalog.json 列着可以安装的插件。从别人的目录安装前会问你信不信任。",
                    "A list is a Git repository whose gugugaga-catalog.json names plugins. You are asked before anything from somebody else’s list is installed.",
                ),
                12.5,
                quiet,
            )
            .lines(3),
            self.settings_part("", rows.collect()),
            row(line).gap(8.0),
        ];
        if let Some(error) = &writes.error {
            parts.push(words(error, 12.5, theme.destructive).lines(5));
        }
        parts
    }
}
