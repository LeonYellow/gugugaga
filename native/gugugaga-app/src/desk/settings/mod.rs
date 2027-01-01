//! The settings. Plain choices come from one table; what needs more has a module of its own.

mod agents;
mod cleanup;
mod found;
mod general;
mod guide;
mod keys;
mod look;
mod mark;
mod models;
mod plugins;
mod project;
mod servers;
mod skills;
mod table;
pub(in crate::desk) mod usage;

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::rc::Rc;

pub use self::agents::{ChangeModel, Offer};
pub use self::cleanup::size;
pub use self::found::all as everything;
pub use self::look::Looks;
use self::table::{sheet, Kind as Way, GROUPS, SHEETS};
pub use self::table::{Page, Setting};
use super::editor::LETTERS;
use super::parts::*;
use super::sidebar::HEADER;
use super::{Desk, Mode};

/// How wide a page is at most, and the list of pages.
const WIDE: f64 = 860.0;
const NAV: f64 = 220.0;

#[derive(Default)]
pub struct SettingsState {
    page: Page,
    /// The project whose page is shown.
    project: Option<String>,
    query: String,
    /// A row or a part somebody was brought to, which stands out for a moment.
    landing: Option<table::Said>,
    /// What the user was at before.
    before: Mode,
    /// Texts that are being written, by the names of their settings. They count once that is over.
    typed: HashMap<String, String>,
    fonts: Vec<String>,
    looks: Looks,
    keys: keys::KeysState,
    agents: agents::AgentsState,
    pub(super) models: models::ModelsState,
    general: general::GeneralState,
    pub(in crate::desk) usage: usage::UsageState,
    skills: skills::SkillsState,
    cleanup: cleanup::CleanupState,
    plugins: plugins::PluginsState,
    about: project::ProjectState,
    guide: Option<guide::Guide>,
}

impl SettingsState {
    pub fn learn_keys(&mut self, snapshot: &Value) {
        self.keys.file = snapshot.clone();
    }

    /// Whether the next keys are for a command, and not for the app.
    pub fn records_keys(&self) -> bool {
        self.keys.recording.is_some()
    }
}

/// A value the way the table writes it.
pub(in crate::desk) fn written(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        // Whole numbers have no point, however they were saved.
        Value::Number(number) => match number.as_f64() {
            Some(it) if it.fract() == 0.0 => format!("{it:.0}"),
            _ => number.to_string(),
        },
        other => other.to_string(),
    }
}

/// The settings to save when one has a new value, which may be a part of one.
fn changed(all: &Value, key: &str, value: Value) -> Value {
    let Some((first, rest)) = key.split_once('.') else {
        return json!({ key: value });
    };
    let mut whole = all[first].clone();
    let mut at = &mut whole;
    for part in rest.split('.') {
        if !at.is_object() {
            *at = json!({});
        }
        at = &mut at[part];
    }
    *at = value;
    json!({ first: whole })
}

impl Desk {
    pub(super) fn open_settings(&mut self, page: Page) {
        self.uncover();
        if self.mode != Mode::Settings {
            self.settings_view.before = self.mode;
        }
        self.mode = Mode::Settings;
        self.show_settings(page);
    }

    /// Opens the page of one project.
    pub(super) fn open_project_settings(&mut self, project: &str) {
        self.settings_view.project = Some(project.to_owned());
        self.open_settings(Page::Project);
    }

    /// Opens Settings -> Agents with `agent` expanded so the user can fix its path or model.
    pub(super) fn open_agent_settings(&mut self, agent: &str) {
        self.open_settings(Page::Agents);
        self.expand_agent_setting(agent);
    }

    pub(super) fn refresh_settings_on_focus(&mut self) {
        if self.mode == Mode::Settings
            && matches!(self.settings_view.page, Page::Rights | Page::Notices)
        {
            self.load_rights();
        }
        self.recount_limits();
    }

    pub(super) fn leave_settings(&mut self) {
        self.finish_typing();
        self.settings_view.query.clear();
        self.mode = self.settings_view.before;
        self.want_keys();
    }

    fn show_settings(&mut self, page: Page) {
        self.finish_typing();
        let own = &mut self.settings_view;
        own.page = page;
        own.landing = None;
        own.query.clear();
        own.keys.recording = None;
        match page {
            Page::General => self.load_general(),
            Page::Look => self.load_looks(),
            Page::Terminal => {
                self.load_fonts();
                self.load_looks();
                self.load_terminals();
            }
            Page::Editor => self.load_fonts(),
            Page::Agents => {
                self.load_all_agents();
                self.load_model_providers();
                self.recount_limits();
            }
            Page::Models => self.load_model_providers(),
            Page::Git => self.load_all_agents(),
            Page::Notices | Page::Rights => self.load_rights(),
            Page::Usage => self.load_usage(),
            Page::Skills => self.load_skills(),
            Page::Cleanup => self.load_cleanup(),
            Page::Plugins => self.open_plugins(),
            Page::Project => self.load_project(),
            Page::Chat | Page::Quick | Page::Keys => {}
        }
    }

    /// Escape stops what goes on first, and then leaves.
    pub(super) fn escape_settings(&mut self) {
        let own = &mut self.settings_view;
        if own.keys.recording.take().is_some() {
            return;
        }
        if !own.typed.is_empty() {
            own.typed.clear();
            self.window.clear_focus();
        } else if !own.query.is_empty() {
            own.query.clear();
        } else if own.page != Page::Plugins || !self.leave_plugin() {
            self.leave_settings();
        }
    }

    // ---- values ----

    fn setting_of(&self, key: &str) -> &Value {
        key.split('.').fold(&self.settings, |at, part| &at[part])
    }

    fn set_setting(&mut self, key: &str, value: Value) {
        if *self.setting_of(key) != value {
            let updates = changed(&self.settings, key, value);
            self.change_settings(updates);
        }
    }

    pub(super) fn matters(&self, setting: &Setting) -> bool {
        let is_so = |(key, wanted): (&str, &[&str])| {
            wanted.contains(&written(self.setting_of(key)).as_str())
        };
        setting.when.is_none_or(is_so)
    }

    /// Everything that was typed and not saved yet counts now.
    pub(super) fn finish_typing(&mut self) {
        let typed: Vec<String> = self.settings_view.typed.keys().cloned().collect();
        for key in typed {
            self.finish_text(&key);
        }
    }

    fn finish_text(&mut self, key: &str) {
        let Some(text) = self.settings_view.typed.remove(key) else {
            return;
        };
        let rows = SHEETS.iter().flat_map(|it| it.parts).flat_map(|it| it.rows);
        match rows.clone().find(|it| it.key == key).map(|it| &it.kind) {
            Some(Way::Number { least, most, .. }) => {
                if let Ok(number) = text.trim().parse::<f64>() {
                    self.set_number(key, number.clamp(*least, *most));
                }
            }
            Some(_) => self.set_setting(key, json!(text.trim())),
            None => self.finish_other_text(key, text),
        }
    }

    fn set_number(&mut self, key: &str, number: f64) {
        // Steps such as 0.05 do not add up exactly.
        let number = (number * 1000.0).round() / 1000.0;
        let value = if number.fract() == 0.0 {
            json!(number as i64)
        } else {
            json!(number)
        };
        self.set_setting(key, value);
    }

    fn load_fonts(&mut self) {
        if self.settings_view.fonts.is_empty() {
            self.client.ask("settings:listFonts", vec![], |desk, all| {
                let all = all.unwrap_or_default();
                let all = all.as_array().into_iter().flatten();
                let all = all.filter_map(|it| it.as_str().map(ToOwned::to_owned));
                desk.settings_view.fonts = all.collect();
            });
        }
    }

    // ---- the page ----

    pub(super) fn settings_page(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view;
        let query = own.query.trim().to_lowercase();
        let (title, parts) = if query.is_empty() {
            (self.page_title(), self.page_parts())
        } else {
            let title = self.say("搜索结果", "Results").to_owned();
            (title, self.found_parts(&query))
        };
        let mut shown = vec![words(title, 20.0, theme.foreground).semibold()];
        shown.extend(parts);
        let content = column(shown).gap(18.0).max_width(WIDE).grow();
        let content = row([content]).align(Align::Start).justify(Align::Center);
        let page = scroll([content.pad(26.0, 32.0, 48.0, 32.0)])
            .key(format!(
                "settings {:?} {:?} {}",
                own.page,
                own.project,
                self.plugin_place()
            ))
            .reveals(own.landing.map(|it| format!("landing {}", it.0)))
            .name("settings page");
        let top = row([]).height(HEADER).drags_window();
        row([
            self.settings_nav(),
            upright_line(theme.border),
            column([top, page.grow()]).grow(),
        ])
        .stretch()
        .background(theme.background)
    }

    fn page_title(&self) -> String {
        let own = &self.settings_view;
        if own.page == Page::Project {
            let project = self.projects.iter();
            let project = project
                .clone()
                .find(|it| Some(&it.id) == own.project.as_ref());
            return project
                .map(|it| self.project_display_name(it).to_owned())
                .unwrap_or_default();
        }
        if let Some(title) = self.plugin_title().filter(|_| own.page == Page::Plugins) {
            return title;
        }
        let title = sheet(own.page).title;
        self.say(title.0, title.1).to_owned()
    }

    fn page_parts(&self) -> Vec<Element> {
        let page = self.settings_view.page;
        if page == Page::Project {
            return self.project_parts();
        }
        let mut parts = Vec::new();
        if page == Page::Agents {
            parts.extend(self.agent_parts());
        }
        if page == Page::Models {
            parts.extend(self.model_provider_parts());
        }
        if page == Page::Keys {
            parts.extend(self.key_parts());
        }
        for (at, part) in sheet(page).parts.iter().enumerate() {
            let rows = part.rows.iter().filter(|it| self.matters(it));
            let mut rows: Vec<Element> = rows.map(|it| self.setting_row(it)).collect();
            if at == 0 && page == Page::Look {
                rows.push(self.zoom_row());
            }
            parts.push(self.settings_part(self.say(part.title.0, part.title.1), rows));
            if at == 0 && page == Page::Look {
                parts.push(self.theme_part());
                parts.push(self.status_bar_settings_part());
            }
            if at == 0 && page == Page::Terminal {
                parts.push(self.terminal_theme_part());
            }
        }
        match page {
            Page::General => parts.extend(self.general_parts()),
            Page::Terminal => parts.extend(self.terminal_parts()),
            Page::Git => {
                parts.extend(self.writer_parts());
            }
            Page::Notices => parts.extend(self.notice_parts()),
            Page::Rights => parts.extend(self.rights_parts()),
            Page::Usage => parts.extend(self.usage_parts()),
            Page::Quick => parts.push(self.quick_settings_part()),
            Page::Skills => parts.extend(self.skill_parts()),
            Page::Cleanup => parts.extend(self.cleanup_parts()),
            Page::Plugins => parts.extend(self.plugin_parts()),
            Page::Chat => parts.push(self.chat_extra_part()),
            _ => {}
        }
        parts
    }

    fn chat_extra_part(&self) -> Element {
        let theme = &self.theme;
        let reset_row = self.settings_row(
            self.say("重置聊天外观", "Reset Chat Appearance"),
            self.say(
                "恢复字号、行高、对比度和宽度为默认设置",
                "Restore font size, line height, contrast, and width to defaults",
            ),
            vec![button(
                theme,
                self.say("重置", "Reset"),
                Kind::Secondary,
                on(|desk| {
                    desk.change_settings(json!({
                        "nativeChatAppearance": {
                            "matchTerminalInterface": false,
                            "contrast": 100,
                            "fontFamily": "",
                            "fontSize": 13,
                            "codeFontSize": 12,
                            "lineHeight": 1.5,
                            "width": "comfortable"
                        }
                    }));
                }),
            )
            .height(28.0)],
        );
        let clear_row = self.settings_row(
            self.say("清除搜索数据", "Clear Search Data"),
            self.say(
                "移除本地会话搜索缓存，不会影响你的智能体会话记录",
                "Remove local session search cache; your agent sessions stay intact",
            ),
            vec![button(
                theme,
                self.say("清除", "Clear"),
                Kind::Secondary,
                on(|desk| {
                    let mut d = Dialog::new(
                        desk.say("清除此计算机上的搜索数据？", "Clear search data on this computer?"),
                        desk.say("清除", "Clear"),
                        |desk, _| {
                            desk.close_dialog();
                            desk.client.ask("aiVault:clearSearchIndex", vec![], |desk, res| {
                                if res.is_ok() {
                                    let msg = desk.say("搜索数据已清除", "Search data cleared.").to_owned();
                                    desk.tell(msg, None);
                                } else {
                                    let msg = desk.say("无法清除搜索数据，请重试", "Could not clear search data. Try again.").to_owned();
                                    desk.complain(msg);
                                }
                            });
                        },
                    );
                    d.detail = desk
                        .say(
                            "从此计算机移除可搜索副本，不会影响你的智能体会话。",
                            "Removes the searchable copy from this computer. Your agent sessions are not affected.",
                        )
                        .to_owned();
                    desk.open_dialog(d);
                }),
            )
            .height(28.0)],
        );
        self.settings_part(
            self.say("维护与重置", "Reset & Maintenance"),
            vec![reset_row, clear_row],
        )
    }

    /// Settings from all pages that fit what is looked for, and the pages that lead further.
    fn found_parts(&self, query: &str) -> Vec<Element> {
        let words_of = |it: &table::Said| format!("{} {}", it.0, it.1).to_lowercase();
        let fits = |text: &str| query.split_whitespace().all(|word| text.contains(word));
        let mut parts = Vec::new();
        for sheet in SHEETS {
            let title = self.say(sheet.title.0, sheet.title.1);
            let rows = sheet.parts.iter().flat_map(|it| it.rows);
            let rows = rows.filter(|it| {
                let own = format!("{} {}", words_of(&it.title), words_of(&it.about));
                self.matters(it) && fits(&own)
            });
            let mut rows: Vec<Element> = rows.map(|it| self.setting_row(it)).collect();
            rows.extend(self.other_rows(sheet.page, fits));
            if fits(&format!(
                "{} {}",
                words_of(&sheet.title),
                sheet.words.to_lowercase()
            )) {
                let page = sheet.page;
                let open = on(move |desk| desk.show_settings(page));
                let more = icon("chevron.right", 11.0, self.theme.muted_foreground);
                let line =
                    self.settings_row(self.say("打开这一页", "Open This Page"), "", vec![more]);
                rows.push(line.name(format!("open {title}")).on_click(open));
            }
            if !rows.is_empty() {
                parts.push(self.settings_part(title, rows));
            }
        }
        if parts.is_empty() {
            let none = self.say("没有找到", "Nothing found");
            parts.push(words(none, 13.0, self.theme.muted_foreground));
        }
        parts
    }

    pub(in crate::desk) fn focus_settings_search(&mut self) {
        self.tree.focus("settings search");
    }

    fn settings_nav(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view;
        let back = self.say("返回", "Back");
        let back_btn = row([
            icon("chevron.left", 11.5, theme.foreground),
            words(back, 12.5, theme.foreground).medium(),
        ])
        .name(back)
        .hint(format!("{back} Esc"))
        .gap(5.0)
        .height(26.0)
        .pad_x(8.0)
        .radius(6.0)
        .hover(theme.sidebar_accent)
        .on_click(on(Desk::leave_settings));
        let top = row([back_btn, space().drags_window()]).height(HEADER).pad(
            0.0,
            8.0,
            0.0,
            self.lights().max(10.0),
        );
        let mut search = typed(theme, &own.query, self.say("搜索设置", "Search settings"));
        search.focused = true;
        search.changed = Some(hears(|desk, text| desk.settings_view.query = text));
        let search = row([
            icon("magnifyingglass", 13.0, theme.muted_foreground),
            field(search).key("settings search").name("settings search"),
        ]);
        let search = search.gap(6.0).height(30.0).pad_x(9.0).radius(7.0);
        let search = search.background(theme.sidebar_accent);
        let link = |sign: Element, title: &str, active: bool, act: Handler<Click>| {
            let color = if active {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            row([sign, words(title, 13.0, color).medium().grow()])
                .name(format!("settings {title}"))
                .gap(9.0)
                .height(30.0)
                .pad_x(9.0)
                .radius(7.0)
                .background_if(
                    active,
                    theme.accent.alpha(if theme.dark { 0.65 } else { 1.0 }),
                )
                .hover(theme.sidebar_accent)
                .on_click(act)
        };
        let heading = |title: &str| {
            row([words(title, 11.5, theme.muted_foreground).medium()]).pad(14.0, 9.0, 4.0, 9.0)
        };
        let mut links = Vec::new();
        for (title, pages) in GROUPS {
            if !title.0.is_empty() {
                links.push(heading(self.say(title.0, title.1)));
            }
            for page in *pages {
                let (page, sheet) = (*page, sheet(*page));
                let active = own.page == page && own.query.is_empty();
                let color = if active {
                    theme.foreground
                } else {
                    theme.muted_foreground
                };
                links.push(link(
                    row([icon(sheet.symbol, 13.0, color)])
                        .width(16.0)
                        .justify(Align::Center),
                    self.say(sheet.title.0, sheet.title.1),
                    active,
                    on(move |desk| desk.show_settings(page)),
                ));
            }
        }
        if !self.projects.is_empty() {
            links.push(heading(self.say("项目", "Projects")));
        }
        for project in &self.projects {
            let active = own.page == Page::Project && own.project.as_ref() == Some(&project.id);
            let active = active && own.query.is_empty();
            let id = project.id.clone();
            links.push(link(
                self.mark(&project.id, 16.0),
                self.project_display_name(project),
                active,
                on(move |desk| {
                    desk.finish_typing();
                    desk.settings_view.project = Some(id.clone());
                    desk.show_settings(Page::Project);
                }),
            ));
        }
        column([
            top,
            row([search.grow()]).pad(4.0, 8.0, 6.0, 8.0),
            scroll([column(links).gap(2.0).pad(0.0, 8.0, 16.0, 8.0)]).name("settings pages"),
        ])
        .width(NAV)
        .background(theme.sidebar)
    }

    // ---- rows ----

    /// Some rows in one frame, below what they have in common.
    pub(in crate::desk) fn settings_part(&self, title: &str, rows: Vec<Element>) -> Element {
        self.settings_part_with_action(title, None, rows)
    }

    pub(in crate::desk) fn settings_part_with_action(
        &self,
        title: &str,
        action: Option<Element>,
        rows: Vec<Element>,
    ) -> Element {
        let theme = &self.theme;
        let mut lines = Vec::new();
        for (at, one) in rows.into_iter().enumerate() {
            if at > 0 {
                lines.push(line(theme.border));
            }
            lines.push(one);
        }
        let mut parts = Vec::new();
        let lit = self.is_landing(title);
        if !title.is_empty() || action.is_some() {
            let label = words(title, 13.0, theme.foreground).semibold();
            let heading = if lit {
                row([label.background(theme.accent).radius(4.0)])
            } else {
                label
            };
            if let Some(act) = action {
                parts.push(row([heading.grow(), act]).gap(8.0));
            } else {
                parts.push(heading);
            }
        }
        if !lines.is_empty() {
            let card = column(lines)
                .stretch()
                .radius(10.0)
                .clip()
                .border(theme.border);
            parts.push(card.background(theme.card));
        }
        self.landed(lit, column(parts).gap(8.0))
    }

    /// Something that has to be in sight, because somebody was brought to it.
    fn landed(&self, is_it: bool, shown: Element) -> Element {
        match self.settings_view.landing.filter(|_| is_it) {
            Some(title) => shown.key(format!("landing {}", title.0)),
            None => shown,
        }
    }

    /// What something is called and does on the left, and what can be done with it on the right.
    pub(in crate::desk) fn settings_row(
        &self,
        title: &str,
        about: &str,
        controls: Vec<Element>,
    ) -> Element {
        let theme = &self.theme;
        let title_shown = platform_keys_copy(title);
        let about_shown = platform_keys_copy(about);
        let mut said = Vec::new();
        if !title_shown.is_empty() {
            said.push(words(title_shown.as_ref(), 13.0, theme.foreground).lines(2));
        }
        if !about_shown.is_empty() {
            said.push(words(about_shown.as_ref(), 12.0, theme.muted_foreground).lines(4));
        }
        let lit = self.is_landing(title);
        let shown = row([column(said).gap(3.0).grow(), row(controls).gap(8.0)])
            .name(format!("{} {title}", if lit { "landed" } else { "row" }))
            .gap(16.0)
            .min_height(44.0)
            .pad(9.0, 14.0, 9.0, 14.0)
            .background_if(lit, theme.accent);
        self.landed(lit, shown)
    }

    fn setting_row(&self, setting: &Setting) -> Element {
        let (title, about) = (setting.title, setting.about);
        let (title, about) = (self.say(title.0, title.1), self.say(about.0, about.1));
        let (key, value) = (setting.key, self.setting_of(setting.key));
        let control = match &setting.kind {
            Way::Switch | Way::Reversed => {
                let reversed = matches!(setting.kind, Way::Reversed);
                let on = (*value == true) != reversed;
                switch(Switch {
                    on,
                    enabled: true,
                    changed: Some(hears(move |desk: &mut Self, on: bool| {
                        desk.set_setting(key, json!(on != reversed));
                    })),
                })
                .name(title)
            }
            Way::Choice(all) => {
                let choices = all.iter().map(|it| (it.0, self.say(it.1 .0, it.1 .1)));
                self.choice(
                    title,
                    choices.collect(),
                    &written(value),
                    move |desk, chosen| {
                        let number = chosen.parse::<i64>().map(|it| json!(it));
                        desk.set_setting(key, number.unwrap_or_else(|_| json!(chosen)));
                    },
                )
            }
            Way::Number {
                least,
                most,
                step,
                unit,
            } => self.number(key, title, (*least, *most, *step), self.say(unit.0, unit.1)),
            Way::Text(hint) => self.text_setting(key, title, self.say(hint.0, hint.1)),
            Way::Font => self.font_choice(key, title),
            Way::Folder => return self.folder_row(key, title, about),
        };
        self.settings_row(title, about, vec![control])
    }

    /// A few choices side by side, or in a menu when they are many.
    pub(super) fn choice(
        &self,
        name: &str,
        all: Vec<(&'static str, &'static str)>,
        chosen: &str,
        choose: impl Fn(&mut Self, &'static str) + 'static,
    ) -> Element {
        let theme = &self.theme;
        let letters: usize = all.iter().map(|it| it.1.chars().count()).sum();
        if all.len() <= 3 && letters <= 26 {
            let chosen = all.iter().find(|it| it.0 == chosen).map_or("", |it| it.0);
            return self.segments(name, &all, chosen, choose);
        }
        let choose = Rc::new(choose);
        let shown = all.iter().find(|it| it.0 == chosen).map(|it| it.1);
        let shown_text = platform_keys_copy(shown.unwrap_or(chosen));
        let shown = words(shown_text.as_ref(), 12.5, theme.foreground).shrink();
        let chosen = chosen.to_owned();
        let items = Rc::new(move || {
            let one = |it: &(&'static str, &'static str)| -> Item {
                let (id, choose) = (it.0, Rc::clone(&choose));
                let label = platform_keys_copy(it.1);
                let one = item(label.as_ref(), move |desk| choose(desk, id));
                one.checked(id == chosen).into()
            };
            all.iter().map(one).collect()
        });
        chooser(theme, name, vec![shown], items)
    }

    pub(in crate::desk) fn segments<T: Copy + PartialEq + 'static>(
        &self,
        name: &str,
        all: &[(T, &'static str)],
        chosen: T,
        choose: impl Fn(&mut Self, T) + 'static,
    ) -> Element {
        let theme = &self.theme;
        let choose = Rc::new(choose);
        let one = |(id, title): &(T, &'static str)| {
            let (id, active, choose) = (*id, *id == chosen, Rc::clone(&choose));
            let color = if active {
                theme.foreground
            } else {
                theme.muted_foreground
            };
            let shown = platform_keys_copy(title);
            row([words(shown.as_ref(), 12.5, color).medium()])
                .name(format!("{name}: {title}"))
                .justify(Align::Center)
                .height(24.0)
                .pad_x(10.0)
                .radius(6.0)
                .background_if(active, theme.accent)
                .hover(theme.accent.alpha(0.5))
                .on_click(on(move |desk| choose(desk, id)))
        };
        let all = row(all.iter().map(one)).gap(2.0).padding(2.0).radius(8.0);
        all.name(name).border(theme.border)
    }

    /// A field for what is only saved once the user is done with it.
    fn text_setting(&self, key: &str, name: &str, hint: &str) -> Element {
        let typed_text = self.settings_view.typed.get(key).cloned();
        let shown = typed_text.unwrap_or_else(|| written(self.setting_of(key)));
        boxed(
            &self.theme,
            self.late_field(key, &shown, hint).name(name.to_owned()),
        )
        .width(230.0)
    }

    fn late_field(&self, key: &str, shown: &str, hint: &str) -> Element {
        let mut text = typed(&self.theme, shown, hint);
        let own = key.to_owned();
        text.changed = Some(hears(move |desk: &mut Self, text: String| {
            desk.settings_view.typed.insert(own.clone(), text);
        }));
        let own = key.to_owned();
        text.blurred = Some(hears(move |desk: &mut Self, ()| desk.finish_text(&own)));
        let own = key.to_owned();
        text.key = Some(Rc::new(move |key| {
            let is_done = matches!(key, Key::Enter { .. });
            if is_done {
                let own = own.clone();
                super::enter(move |desk| desk.finish_text(&own));
            }
            is_done
        }));
        field(text)
    }

    fn number(
        &self,
        key: &'static str,
        name: &str,
        (least, most, step): (f64, f64, f64),
        unit: &str,
    ) -> Element {
        let theme = &self.theme;
        // Only the size of the editor may never have been set.
        let value = self.setting_of(key).as_f64().unwrap_or(LETTERS);
        let typed_text = self.settings_view.typed.get(key).cloned();
        let shown = typed_text.unwrap_or_else(|| written(&json!(value)));
        let turn = |sign: &str, hint: &str, by: f64| {
            let next = (value + by).clamp(least, most);
            let act = on(move |desk| {
                desk.settings_view.typed.remove(key);
                desk.set_number(key, next);
            });
            symbol(theme, sign, &format!("{name} {hint}"), act).opacity(if next == value {
                0.35
            } else {
                1.0
            })
        };
        let number = self.late_field(key, &shown, "").name(name.to_owned());
        row([
            turn("minus", self.say("减", "less"), -step),
            boxed(theme, number).width(if most >= 1000.0 { 74.0 } else { 58.0 }),
            words(unit, 12.0, theme.muted_foreground),
            turn("plus", self.say("加", "more"), step),
        ])
        .gap(4.0)
    }

    fn font_choice(&self, key: &'static str, name: &str) -> Element {
        let theme = &self.theme;
        let chosen = written(self.setting_of(key));
        let usual = self.say("默认", "Default");
        let shown = if chosen.is_empty() { usual } else { &chosen };
        let shown = words(shown, 12.5, theme.foreground).shrink();
        let items = menu(move |desk| {
            let chosen = written(desk.setting_of(key));
            let one = |title: &str, font: String, checked: bool| -> Item {
                let one = item(title, move |desk| desk.set_setting(key, json!(font)));
                one.checked(checked).into()
            };
            let usual = desk.say("默认", "Default");
            let mut items = vec![one(usual, String::new(), chosen.is_empty()), Item::Line];
            // Those made for code come first; most others are of no use here.
            let is_mono = |it: &&String| {
                let it = it.to_lowercase();
                [
                    "mono", "code", "menlo", "monaco", "courier", "consol", "hack", "iosevka",
                    "term",
                ]
                .iter()
                .any(|word| it.contains(word))
            };
            let fonts = &desk.settings_view.fonts;
            items.extend(
                fonts
                    .iter()
                    .filter(is_mono)
                    .map(|it| one(it, it.clone(), *it == chosen)),
            );
            let others = fonts.iter().filter(|it| !is_mono(it));
            items.push(Item::Group {
                title: desk.say("其他字体", "Other Fonts").into(),
                items: others
                    .map(|it| one(it, it.clone(), *it == chosen))
                    .collect(),
            });
            items
        });
        chooser(theme, name, vec![shown], items)
    }

    fn folder_row(&self, key: &'static str, title: &str, about: &str) -> Element {
        let theme = &self.theme;
        let chosen = written(self.setting_of(key));
        let start = chosen.clone();
        let pick = on(move |desk| {
            let request = json!({ "defaultPath": start });
            let hear = move |desk: &mut Self, chosen: Result<Value, String>| {
                if let Some(folder) = chosen.unwrap_or_default().as_str() {
                    desk.set_setting(key, json!(folder));
                }
            };
            desk.client.ask("shell:pickDirectory", vec![request], hear);
        });
        let about = if chosen.is_empty() {
            about.to_owned()
        } else {
            chosen
        };
        let choose = button(theme, self.say("选择…", "Choose…"), Kind::Secondary, pick);
        self.settings_row(title, &about, vec![choose])
    }
}

/// Translates macOS modifier glyphs in static `const SHEETS` copy to Windows labels at render time.
fn platform_keys_copy(text: &str) -> std::borrow::Cow<'_, str> {
    if !cfg!(windows)
        || !text.chars().any(|c| {
            matches!(
                c,
                '\u{2318}' | '\u{21E7}' | '\u{2325}' | '\u{2303}' | '\u{21A9}'
            )
        })
    {
        return std::borrow::Cow::Borrowed(text);
    }
    std::borrow::Cow::Owned(map_mac_symbols_for_windows(text))
}

fn map_mac_symbols_for_windows(text: &str) -> String {
    text.replace("\u{2318}\u{21A9}/Ctrl+Enter", "Ctrl+Enter")
        .replace("\u{2318}/Ctrl", "Ctrl")
        .replace("\u{21E7}\u{2318} ", "Ctrl+Shift ")
        .replace("\u{21E7}\u{2318}", "Ctrl+Shift")
        .replace("\u{2318}+ ", "Ctrl++ ")
        .replace("\u{2318}+", "Ctrl+")
        .replace("\u{2318} ", "Ctrl+")
        .replace('\u{2318}', "Ctrl+")
        .replace("\u{21E7} ", "Shift+")
        .replace('\u{21E7}', "Shift+")
        .replace("\u{2325}+", "Alt+")
        .replace("\u{2325} ", "Alt+")
        .replace('\u{2325}', "Alt+")
        .replace('\u{2303}', "Ctrl+")
        .replace('\u{21A9}', "Enter")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_static_setting_shortcuts_for_windows() {
        assert_eq!(
            map_mac_symbols_for_windows("选择 \u{2318} Enter 或 \u{21E7} Enter"),
            "选择 Ctrl+Enter 或 Shift+Enter"
        );
        assert_eq!(
            map_mac_symbols_for_windows("\u{2318}+ 和 \u{2318}- 也能调"),
            "Ctrl++ 和 Ctrl+- 也能调"
        );
        assert_eq!(
            map_mac_symbols_for_windows("\u{2318}+点击始终直接打开"),
            "Ctrl+点击始终直接打开"
        );
        assert_eq!(
            map_mac_symbols_for_windows("按住 \u{21E7}\u{2318} 点"),
            "按住 Ctrl+Shift 点"
        );
        assert_eq!(
            map_mac_symbols_for_windows("按住 \u{2318}/Ctrl 或 \u{2318}\u{21A9}/Ctrl+Enter"),
            "按住 Ctrl 或 Ctrl+Enter"
        );
    }

    #[test]
    fn changes_a_part_of_a_setting() {
        let all = json!({ "a": 1, "b": { "x": true, "y": 2 } });
        assert_eq!(changed(&all, "a", json!(2)), json!({ "a": 2 }));
        assert_eq!(
            changed(&all, "b.y", json!(3)),
            json!({ "b": { "x": true, "y": 3 } })
        );
        assert_eq!(
            changed(&all, "c.z.w", json!(1)),
            json!({ "c": { "z": { "w": 1 } } })
        );
        assert_eq!(
            [
                written(&json!(30.0)),
                written(&json!(1.15)),
                written(&json!(true))
            ],
            ["30", "1.15", "true"]
        );
    }
}
