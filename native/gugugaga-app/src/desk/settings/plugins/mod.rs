//! Plugins: what is installed, and what the lists offer.

mod detail;
mod fetch;
mod lists;
mod source;
mod wear;
mod words;

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

use super::{table::Said, written};
use crate::desk::parts::*;
use crate::desk::sidebar::by_name;
use crate::desk::Desk;

/// How many are listed at first, and how many more with every click.
const SHOWN: usize = 60;

#[derive(Default)]
pub struct PluginsState {
    installed: Vec<Value>,
    offered: Vec<Value>,
    lists: Vec<Value>,
    known: bool,
    query: String,
    filter: Filter,
    /// Only what brings this, or what a single list has.
    kind: Option<&'static str>,
    from: Option<String>,
    by_name: bool,
    more: usize,
    /// Those something is being done with, and what went wrong the last time.
    busy: HashSet<String>,
    failed: HashMap<String, String>,
    round: fetch::Round,
    writes: lists::Lists,
    /// Pages over the list. The last one is shown.
    open: Vec<Place>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Filter {
    #[default]
    All,
    Installed,
    Updates,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Place {
    One(String),
    Lists,
}

/// The kinds the list can be narrowed to, with what plugins call them.
const KINDS: [(&str, Said, &str, &[&str]); 3] = [
    (
        "themes",
        ("主题", "Themes"),
        "paintpalette",
        &["app-theme", "terminal-theme"],
    ),
    (
        "syntax",
        ("语言", "Languages"),
        "chevron.left.forwardslash.chevron.right",
        &["syntax"],
    ),
    (
        "icons",
        ("图标", "Icons"),
        "square.on.circle",
        &["icon-theme"],
    ),
];

/// What a plugin brings, and whether this interface has a use for it.
fn brings(kind: &str) -> (Said, bool) {
    match kind {
        "app-theme" => (("主题", "Theme"), true),
        "terminal-theme" => (("终端配色", "Terminal Colours"), true),
        "icon-theme" => (("文件图标", "File Icons"), true),
        "syntax" => (("语法高亮", "Syntax"), true),
        _ => (("其他", "Other"), false),
    }
}

/// The kinds of what a plugin brings. Not every list says so outright.
fn kinds_of(plugin: &Value) -> Vec<&str> {
    let told = plugin["types"].as_array();
    if let Some(told) = told.or(plugin["release"]["types"].as_array()) {
        return told.iter().filter_map(Value::as_str).collect();
    }
    let all = plugin["release"]["contributes"].as_array();
    let all = all.into_iter().flatten();
    let mut kinds: Vec<&str> = all
        .filter_map(|it| it["kind"].as_str())
        .map(|it| match it {
            "themes" => "app-theme",
            "terminalThemes" => "terminal-theme",
            "iconThemes" => "icon-theme",
            "syntaxes" => "syntax",
            other => other,
        })
        .collect();
    kinds.dedup();
    kinds
}

impl Desk {
    pub(super) fn open_plugins(&mut self) {
        let own = &mut self.settings_view.plugins;
        own.open.clear();
        own.query.clear();
        self.load_plugins();
    }

    pub(super) fn load_plugins(&mut self) {
        self.client.ask("plugins:list", vec![], |desk, all| {
            let all = all.unwrap_or_default();
            desk.settings_view.plugins.installed = all.as_array().cloned().unwrap_or_default();
        });
        let offered = "plugins:listMarketplacePlugins";
        self.client.ask(offered, vec![], |desk, all| {
            let all = all.unwrap_or_default();
            let own = &mut desk.settings_view.plugins;
            own.offered = all.as_array().cloned().unwrap_or_default();
            own.known = true;
        });
        self.client
            .ask("plugins:listMarketplaces", vec![], |desk, all| {
                let all = all.unwrap_or_default();
                desk.settings_view.plugins.lists = all.as_array().cloned().unwrap_or_default();
            });
        // Whether something is in use shows in the list, too.
        self.load_looks();
    }

    /// Plugins were changed somewhere else.
    pub(in crate::desk) fn hear_plugins(&mut self) {
        if self.settings_view.plugins.known {
            self.load_plugins();
        }
    }

    /// Shows a single plugin, wherever the user is.
    pub(in crate::desk) fn show_plugin(&mut self, key: &str) {
        self.open_settings(super::Page::Plugins);
        self.open_plugin_place(Place::One(key.to_owned()));
    }

    pub(super) fn plugin_title(&self) -> Option<String> {
        match self.settings_view.plugins.open.last()? {
            Place::One(key) => Some(self.name_of_plugin(key)),
            Place::Lists => Some(self.say("插件目录", "Lists of Plugins").into()),
        }
    }

    /// Tells the pages apart, so that each keeps where it was scrolled to.
    pub(super) fn plugin_place(&self) -> String {
        format!("{:?}", self.settings_view.plugins.open.last())
    }

    /// Goes back from a plugin to the list. False when it is shown already.
    pub(super) fn leave_plugin(&mut self) -> bool {
        self.settings_view.plugins.open.pop().is_some()
    }

    fn plugin_done(&mut self, key: &str, told: Result<Value, String>) -> Option<Value> {
        let own = &mut self.settings_view.plugins;
        own.busy.remove(key);
        let told = match told {
            Ok(told) if told["ok"] == false => Err(written(&told["error"])),
            other => other,
        };
        self.load_plugins();
        let told = told.map_err(|error| self.plugin_trouble(&error));
        told.map_err(|error| self.complain(error)).ok()
    }

    fn tell_plugin(&mut self, channel: &'static str, key: &str, request: Value) {
        self.settings_view.plugins.busy.insert(key.to_owned());
        let own = key.to_owned();
        self.client.ask(channel, vec![request], move |desk, told| {
            desk.plugin_done(&own, told);
        });
    }

    /// Switches a plugin on or off. On, it is used at once, as the user wants to see it.
    fn turn_plugin(&mut self, key: &str, channel: &'static str, request: Value, on: bool) {
        self.settings_view.plugins.busy.insert(key.to_owned());
        let own = key.to_owned();
        self.client.ask(channel, vec![request], move |desk, told| {
            if desk.plugin_done(&own, told).is_some() && on {
                desk.wear(&own);
            }
        });
    }

    // ---- what it looks like ----

    pub(super) fn plugin_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let Some(place) = self.settings_view.plugins.open.last() else {
            return self.plugin_list();
        };
        let title = self.say("所有插件", "All Plugins");
        let back = row([
            icon("chevron.left", 11.0, theme.muted_foreground),
            words(title, 12.5, theme.muted_foreground).medium(),
        ])
        .name(self.say("回到插件列表", "Back to the plugins"))
        .gap(5.0)
        .height(26.0)
        .pad_x(6.0)
        .radius(6.0)
        .hover(theme.accent)
        .on_click(on(|desk| {
            desk.leave_plugin();
        }));
        let mut parts = vec![row([back, space()])];
        parts.extend(match place {
            Place::One(key) => self.plugin_page(key),
            Place::Lists => self.lists_page(),
        });
        parts
    }

    fn plugin_list(&self) -> Vec<Element> {
        let theme = &self.theme;
        let own = &self.settings_view.plugins;
        let mut search = typed(theme, &own.query, self.say("搜索插件", "Search plugins"));
        search.changed = Some(hears(|desk: &mut Self, text| {
            let own = &mut desk.settings_view.plugins;
            (own.query, own.more) = (text, 0);
        }));
        let updates = own.installed.iter();
        let updates = updates.filter(|it| self.update_of(it).is_some()).count();
        let mut ways = vec![
            (Filter::All, self.say("全部", "All")),
            (Filter::Installed, self.say("已安装", "Installed")),
        ];
        if updates > 0 || own.filter == Filter::Updates {
            ways.push((Filter::Updates, self.say("有更新", "Updates")));
        }
        let title = self.say("显示", "Show");
        let filter = self.segments(title, &ways, own.filter, |desk, chosen| {
            let own = &mut desk.settings_view.plugins;
            (own.filter, own.more) = (chosen, 0);
        });
        let title = self.say("添加", "Add");
        let add = row([
            icon("plus", 12.0, theme.foreground),
            words(title, 13.0, theme.foreground).medium(),
        ])
        .name(self.say("添加插件", "Add a plugin"))
        .gap(5.0)
        .height(30.0)
        .pad_x(12.0)
        .radius(7.0)
        .background(theme.secondary)
        .hover(theme.accent)
        .opens(menu(Self::plugin_menu));
        let head = row([
            boxed(theme, field(search).name("plugin search")).width(220.0),
            filter,
            space(),
            add,
        ]);
        let mut parts = vec![head.gap(10.0), self.kind_chips()];
        parts.extend(self.list_troubles());
        let plain = self.plain_updates();
        if own.filter == Filter::Updates && plain.len() > 1 {
            let title = if self.chinese {
                format!("全部更新（{} 个）", plain.len())
            } else {
                format!("Update All {}", plain.len())
            };
            let all = on(move |desk: &mut Self| desk.update_plugins(plain.clone()));
            let update = button(theme, &title, Kind::Primary, all).name("update all plugins");
            let faint = if own.round.is_on { 0.5 } else { 1.0 };
            parts.push(row([update.opacity(faint), space()]));
        }
        let rows = self.plugin_rows();
        let count = rows.len();
        let most = SHOWN + own.more;
        if rows.is_empty() {
            parts.push(self.no_plugins());
        } else {
            parts.push(self.settings_part("", rows.into_iter().take(most).collect()));
        }
        if count > most {
            let title = if self.chinese {
                format!("再显示一些（还有 {} 个）", count - most)
            } else {
                format!("Show More ({} left)", count - most)
            };
            let more = on(|desk: &mut Self| desk.settings_view.plugins.more += SHOWN);
            let more = button(theme, &title, Kind::Secondary, more).name("more plugins");
            parts.push(row([more, space()]));
        }
        parts
    }

    fn no_plugins(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.plugins;
        let is_narrowed = !own.query.trim().is_empty() || own.kind.is_some() || own.from.is_some();
        let said = match (own.known, own.filter, is_narrowed) {
            (false, ..) => self.say("正在读取…", "Reading…"),
            (_, _, true) => self.say("没有找到", "Nothing found"),
            (_, Filter::Updates, _) => self.say("都是最新的", "Everything is up to date"),
            _ => self.say("还没有插件", "No plugins yet"),
        };
        let mut line = vec![words(said, 13.0, theme.muted_foreground)];
        if own.known && is_narrowed {
            let clear = on(|desk: &mut Self| {
                let own = &mut desk.settings_view.plugins;
                own.query.clear();
                (own.kind, own.from) = (None, None);
            });
            let title = self.say("清除筛选", "Clear Filters");
            line.push(button(theme, title, Kind::Secondary, clear).height(26.0));
        }
        line.push(space());
        row(line).gap(10.0)
    }

    /// Narrows the list to what brings one kind of thing, or to one list, and says how it is ordered.
    fn kind_chips(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.plugins;
        let all: Vec<&Value> = own.installed.iter().chain(&own.offered).collect();
        let mut chips = Vec::new();
        for (id, title, sign, kinds) in KINDS {
            if !all
                .iter()
                .any(|it| kinds_of(it).iter().any(|it| kinds.contains(it)))
            {
                continue;
            }
            let is_on = own.kind == Some(id);
            let color = if is_on {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            let title = self.say(title.0, title.1);
            let chip = row([icon(sign, 11.0, color), words(title, 12.5, color).medium()])
                .name(format!("kind {title}"))
                .gap(5.0)
                .height(26.0)
                .pad_x(10.0)
                .radius(13.0)
                .border(theme.border)
                .background_if(is_on, theme.accent)
                .hover(theme.accent)
                .on_click(on(move |desk| {
                    let own = &mut desk.settings_view.plugins;
                    own.kind = (own.kind != Some(id)).then_some(id);
                    own.more = 0;
                }));
            chips.push(chip);
        }
        if own.lists.len() > 1 {
            let chosen = own.from.clone();
            let shown = own
                .lists
                .iter()
                .find(|it| Some(written(&it["id"])) == chosen);
            let any = self.say("所有目录", "All Lists");
            let shown = shown
                .and_then(|it| it["marketplace"]["name"].as_str())
                .unwrap_or(any);
            let shown = words(shown, 12.5, theme.foreground).shrink();
            let items = menu(move |desk| {
                let chosen = desk.settings_view.plugins.from.clone();
                let one = |title: String, id: Option<String>| -> Item {
                    let is_it = chosen == id;
                    let choose = item(title, move |desk| {
                        desk.settings_view.plugins.from.clone_from(&id);
                    });
                    choose.checked(is_it).into()
                };
                let mut items = vec![one(any.into(), None), Item::Line];
                items.extend(desk.settings_view.plugins.lists.iter().map(|it| {
                    let name = it["marketplace"]["name"].as_str();
                    let name = name.or(it["source"]["url"].as_str()).unwrap_or("?");
                    one(name.to_owned(), Some(written(&it["id"])))
                }));
                items
            });
            chips.push(chooser(theme, "list of the plugins", vec![shown], items));
        }
        chips.push(space());
        let title = self.say("排列", "Order");
        let ways = [
            (false, self.say("按目录", "As Listed")),
            (true, self.say("按名称", "By Name")),
        ];
        chips.push(self.segments(title, &ways, own.by_name, |desk, by_name| {
            desk.settings_view.plugins.by_name = by_name;
        }));
        row(chips).gap(7.0)
    }

    /// Where else plugins come from, and what happens to them by itself.
    fn plugin_menu(&self) -> Vec<Item> {
        let turn = |key: &'static str, on: bool, value: Value, title: &str| -> Item {
            let change = item(title, move |desk| {
                desk.change_settings(json!({ key: value }));
            });
            change.checked(on).into()
        };
        let updates = self.settings["pluginUpdatePolicy"] != "manual";
        let policy = if updates { "manual" } else { "auto" };
        let suggests = self.settings["pluginFileTypeSuggestions"] != false;
        vec![
            item(
                self.say("从 Git 安装…", "Install from Git…"),
                Self::install_from_git,
            )
            .symbol("arrow.down.circle")
            .into(),
            item(
                self.say("从文件夹安装…", "Install from a Folder…"),
                Self::install_from_folder,
            )
            .symbol("folder")
            .into(),
            Item::Line,
            item(self.say("插件目录…", "Lists of Plugins…"), |desk| {
                desk.open_plugin_place(Place::Lists);
            })
            .symbol("list.bullet.rectangle")
            .into(),
            item(
                self.say("刷新目录", "Refresh the Lists"),
                Self::refresh_lists,
            )
            .symbol("arrow.clockwise")
            .into(),
            Item::Line,
            turn(
                "pluginUpdatePolicy",
                updates,
                json!(policy),
                self.say("自动更新", "Update Automatically"),
            ),
            turn(
                "pluginFileTypeSuggestions",
                suggests,
                json!(!suggests),
                self.say(
                    "遇到不认识的文件时推荐插件",
                    "Suggest Plugins for Unknown Files",
                ),
            ),
        ]
    }

    fn plugin_rows(&self) -> Vec<Element> {
        let own = &self.settings_view.plugins;
        let query = own.query.trim().to_lowercase();
        let of_kind = own.kind.and_then(|id| KINDS.iter().find(|it| it.0 == id));
        let fits = |it: &Value| {
            let kinds = kinds_of(it);
            if of_kind.is_some_and(|own| !kinds.iter().any(|it| own.3.contains(it))) {
                return false;
            }
            let kinds: Vec<&str> = kinds
                .iter()
                .map(|it| self.say(brings(it).0 .0, brings(it).0 .1))
                .collect();
            let text = [
                written(&it["name"]),
                self.plugin_text(it, "name"),
                written(&it["description"]),
                self.plugin_text(it, "description"),
                written(&it["pluginKey"]),
                kinds.join(" "),
            ];
            let text = text.join(" ").to_lowercase();
            query.split_whitespace().all(|word| text.contains(word))
        };
        let listing = |key: &Value| own.offered.iter().find(|it| it["pluginKey"] == *key);
        let comes_from = |it: &Value| {
            let listed = listing(&it["pluginKey"]).unwrap_or(it);
            own.from
                .as_ref()
                .is_none_or(|id| listed["marketplaceSourceId"] == id.as_str())
        };
        let mut all: Vec<(bool, &Value)> = Vec::new();
        let installed = own.installed.iter();
        let installed =
            installed.filter(|it| own.filter != Filter::Updates || self.update_of(it).is_some());
        all.extend(installed.map(|it| (true, it)));
        if own.filter == Filter::All {
            let is_there = |key: &Value| own.installed.iter().any(|it| it["pluginKey"] == *key);
            let offered = own.offered.iter().filter(|it| !is_there(&it["pluginKey"]));
            all.extend(offered.map(|it| (false, it)));
        }
        all.retain(|it| fits(it.1) && comes_from(it.1));
        if own.by_name {
            let name = |it: &(bool, &Value)| self.plugin_text(it.1, "name");
            all.sort_by(|a, b| by_name(&name(a), &name(b)));
        }
        let rows = all.into_iter().map(|(is_there, it)| {
            let controls = if is_there {
                self.installed_controls(it)
            } else {
                self.offered_controls(it)
            };
            self.plugin_row(it, controls)
        });
        rows.collect()
    }

    /// What it brings, and whether that is of use here.
    fn plugin_about(&self, plugin: &Value) -> String {
        let kinds: Vec<(Said, bool)> = kinds_of(plugin).into_iter().map(brings).collect();
        let mut names: Vec<&str> = kinds.iter().map(|it| self.say(it.0 .0, it.0 .1)).collect();
        names.dedup();
        let mut about = names.join(self.say("、", ", "));
        if !kinds.is_empty() && kinds.iter().all(|it| !it.1) {
            about += self.say("（咕咕嘎嘎里用不到）", " (of no use here)");
        }
        let text = self.plugin_text(plugin, "description");
        if text.is_empty() {
            about
        } else {
            format!("{text}\n{about}")
        }
    }

    fn plugin_row(&self, plugin: &Value, mut controls: Vec<Element>) -> Element {
        let theme = &self.theme;
        let key = written(&plugin["pluginKey"]);
        let name = self.plugin_text(plugin, "name");
        let mut said = vec![
            words(&name, 13.0, theme.foreground).medium().lines(2),
            words(self.plugin_about(plugin), 12.0, theme.muted_foreground).lines(4),
        ];
        let failed = self.settings_view.plugins.failed.get(&key);
        let error = plugin["error"].as_str().or(failed.map(String::as_str));
        if let Some(error) = error {
            let error = self.plugin_trouble(error);
            said.push(words(error, 12.0, theme.destructive).lines(4));
        }
        let mut chips = self.theme_chips(plugin);
        chips.append(&mut controls);
        let open = key.clone();
        row([
            column(said)
                .gap(3.0)
                .grow()
                .name(format!("plugin {name}"))
                .on_click(on(move |desk| {
                    desk.open_plugin_place(Place::One(open.clone()))
                })),
            row(chips).gap(8.0),
        ])
        .key(format!("plugin {key}"))
        .name(format!("row {name}"))
        .gap(16.0)
        .min_height(44.0)
        .pad(9.0, 14.0, 9.0, 14.0)
    }

    /// The colours of a theme say more than any word.
    fn theme_chips(&self, plugin: &Value) -> Vec<Element> {
        let listing = self.settings_view.plugins.offered.iter();
        let mut listing = listing.filter(|it| it["pluginKey"] == plugin["pluginKey"]);
        let shown = listing.next().map(|it| &it["release"]["themePreview"]);
        let shown = shown.and_then(Value::as_array).into_iter().flatten();
        let chips = shown.take(3).filter_map(|it| {
            let color = |name: &str| gugugaga_kit::theme::Rgba::read(it[name].as_str()?);
            let (back, front) = (color("background")?, color("accent")?);
            let dot = row([]).size(8.0, 8.0).radius(4.0).background(front);
            let chip = row([dot]).justify(Align::Center).size(24.0, 18.0);
            Some(chip.radius(5.0).border(self.theme.border).background(back))
        });
        chips.collect()
    }

    fn installed_controls(&self, plugin: &Value) -> Vec<Element> {
        let theme = &self.theme;
        let key = written(&plugin["pluginKey"]);
        let name = self.plugin_text(plugin, "name");
        let status = plugin["status"].as_str().unwrap_or_default();
        let is_busy = self.settings_view.plugins.busy.contains(&key);
        let mut controls = Vec::new();
        if is_busy {
            controls.push(spinner(14.0));
        } else if let Some(update) = self.update_of(plugin) {
            let own = key.clone();
            let version = written(&update["version"]);
            let title = if self.chinese {
                format!("更新到 {version}")
            } else {
                format!("Update to {version}")
            };
            let act = on(move |desk: &mut Self| desk.update_plugins(vec![own.clone()]));
            let update = button(theme, &title, Kind::Secondary, act).height(28.0);
            controls.push(update.name(format!("update {name}")));
        }
        if status == "pending" {
            let own = key.clone();
            let agreed = plugin["consentFingerprint"].clone();
            let agree = on(move |desk: &mut Self| {
                let request = json!({ "pluginKey": own, "decision": "approve", "reviewedFingerprint": agreed });
                desk.turn_plugin(&own, "plugins:consent", request, true);
            });
            let title = self.say("启用", "Switch On");
            controls.push(button(theme, title, Kind::Secondary, agree).height(28.0));
        } else if status != "invalid" {
            if status == "idle" && !is_busy {
                controls.extend(self.wear_control(&key, &name));
            }
            let own = key.clone();
            let turn = switch(Switch {
                on: status != "disabled",
                enabled: !is_busy,
                changed: Some(hears(move |desk: &mut Self, on: bool| {
                    let request = json!({ "pluginKey": own, "enabled": on });
                    desk.turn_plugin(&own, "plugins:setEnabled", request, on);
                })),
            });
            controls.push(turn.name(format!("use {name}")));
        }
        let hint = format!("{} {name}", self.say("更多操作", "More"));
        let shown = plugin.clone();
        let more = row([icon("ellipsis", 14.0, theme.muted_foreground)]);
        let more = more.name(hint.clone()).hint(hint).justify(Align::Center);
        controls.push(
            more.size(26.0, 26.0)
                .radius(6.0)
                .hover(theme.accent)
                .opens(menu(move |desk| desk.menu_of_plugin(&shown))),
        );
        controls
    }

    fn menu_of_plugin(&self, plugin: &Value) -> Vec<Item> {
        let key = written(&plugin["pluginKey"]);
        let name = self.plugin_text(plugin, "name");
        let (open, copied) = (key.clone(), key.clone());
        let mut items: Vec<Item> = vec![item(self.say("详情", "Details"), move |desk| {
            desk.open_plugin_place(Place::One(open.clone()));
        })
        .symbol("info.circle")
        .into()];
        let copy = item(
            self.say("复制插件编号", "Copy Plugin ID"),
            move |_| {
                gugugaga_kit::clipboard::write(&copied);
            },
        );
        items.push(copy.symbol("doc.on.doc").into());
        if let Some(version) = plugin["rollbackVersion"].as_str() {
            let own = key.clone();
            let title = if self.chinese {
                format!("换成 {version}")
            } else {
                format!("Go Back to {version}")
            };
            let back = item(title, move |desk| {
                let request = json!({ "pluginKey": own });
                desk.tell_plugin("plugins:rollbackMarketplacePlugin", &own, request);
            });
            items.push(back.symbol("arrow.uturn.backward").into());
        }
        items.push(Item::Line);
        if plugin["bundled"] == true {
            let ours = self.say("随咕咕嘎嘎附带", "Comes with GuguGaga");
            items.push(item(ours, |_| {}).enabled(false).into());
        } else {
            let remove = item(self.say("卸载…", "Uninstall…"), move |desk| {
                desk.remove_plugin(&key, &name);
            });
            items.push(remove.symbol("trash").into());
        }
        items
    }

    fn remove_plugin(&mut self, key: &str, name: &str) {
        let own = key.to_owned();
        let title = if self.chinese {
            format!("卸载“{name}”？")
        } else {
            format!("Uninstall “{name}”?")
        };
        let mut dialog = Dialog::new(&title, self.say("卸载", "Uninstall"), move |desk, _| {
            desk.close_dialog();
            desk.tell_plugin("plugins:remove", &own, json!({ "pluginKey": own }));
        });
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    fn offered_controls(&self, plugin: &Value) -> Vec<Element> {
        let theme = &self.theme;
        let (key, name) = (
            written(&plugin["pluginKey"]),
            self.plugin_text(plugin, "name"),
        );
        let list = written(&plugin["marketplaceSourceId"]);
        if self.settings_view.plugins.busy.contains(&key) {
            return vec![spinner(14.0)];
        }
        if let Some(version) = plugin["needs"].as_str() {
            let said = format!("{} {version}", self.say("需要 咕咕嘎嘎", "Needs GuguGaga"));
            return vec![words(said, 12.0, theme.muted_foreground)];
        }
        let title = if self.settings_view.plugins.failed.contains_key(&key) {
            self.say("重试", "Try Again")
        } else {
            self.say("安装", "Install")
        };
        let install = on(move |desk: &mut Self| desk.install_plugin(&key, &list));
        let install = button(theme, title, Kind::Secondary, install).height(28.0);
        vec![install.name(format!("{} {name}", self.say("安装", "Install")))]
    }
}
