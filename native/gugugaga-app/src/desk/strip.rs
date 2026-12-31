//! The tabs above what they show. They keep the width their names need, and move sideways when there
//! is no room for all of them.

use gugugaga_kit::element::*;
use gugugaga_kit::theme::Rgba;
use serde_json::json;
use std::rc::Rc;

use super::drag::Load;
use super::model::{Room, Tab};
use super::parts::*;
use super::room::kind_sign;
use super::sidebar::HEADER;
use super::Desk;

/// How narrow and how wide a tab can be.
const WIDEST: f64 = 220.0;

/// The name of a tab while the user writes another one.
pub struct Naming {
    tab: String,
    text: String,
}

impl Desk {
    /// `ends` says whether it is in the top left corner, and whether in the top right one.
    pub(super) fn tab_strip(
        &self,
        room: &Room,
        workspace: &str,
        group: &str,
        ends: (bool, bool),
    ) -> Element {
        let theme = &self.theme;
        let shown = self.tab_in(room, workspace, group).map(|it| it.id.clone());
        let current = self.current_group(workspace).as_deref() == Some(group);
        let mut parts = Vec::new();
        if ends.0 && self.sidebar_hidden {
            let show = on(|desk: &mut Self| desk.sidebar_hidden = false);
            let hint = self.say("显示侧栏", "Show sidebar");
            let shown = symbol(theme, "sidebar.left", hint, show);
            parts.push(row([shown]).pad(0.0, 6.0, 0.0, self.lights()));
        }
        let tabs = room.tabs_of(group).iter();
        let tabs = tabs.filter_map(|id| room.tabs.get(id));
        let tabs = tabs.map(|it| self.tab(it, group, shown.as_ref() == Some(&it.id), current));
        let reveal = shown.as_ref().map(|it| format!("tab-{it}"));
        parts.push(
            sideways(tabs.collect::<Vec<_>>())
                .reveals(reveal)
                .as_wide_as_needed()
                .key(format!("tabs-{group}"))
                .name("tab-strip")
                .align(Align::Center)
                .gap(3.0)
                .height(HEADER),
        );
        let chat_title = self.say("新建会话", "New session");
        let chat_tip = format!("{} {}", chat_title, self.keymap.of("tab.newSession"))
            .trim_end()
            .to_owned();
        let (ws_chat, grp_chat) = (workspace.to_owned(), group.to_owned());
        parts.push(
            row([icon("square.and.pencil", 13.5, theme.muted_foreground)])
                .name(chat_title)
                .hint(chat_tip)
                .justify(Align::Center)
                .size(26.0, 26.0)
                .radius(6.0)
                .hover(theme.accent)
                .on_click(on(move |desk| {
                    desk.new_workspace_session(&ws_chat, Some(&grp_chat));
                })),
        );
        let hint = self.say("新建标签", "New tab");
        parts.push(
            row([icon("plus", 15.0, theme.muted_foreground)])
                .name(hint)
                .hint(hint)
                .justify(Align::Center)
                .size(26.0, 26.0)
                .radius(6.0)
                .hover(theme.accent)
                .opens(self.new_tab_menu(group)),
        );
        parts.extend(self.quick_tab_bar_button(group));
        if room.groups.len() > 1 {
            let (tab_total, active_cnt) = self.group_live_counts(room, group);
            let mut badge = vec![words(tab_total.to_string(), 10.5, theme.muted_foreground).mono()];
            if active_cnt > 0 {
                badge.push(row([]).size(5.0, 5.0).radius(2.5).background(theme.info));
            }
            parts.push(
                row(badge)
                    .name("group live count")
                    .hint(if self.chinese {
                        format!("此分屏共 {tab_total} 个标签，{active_cnt} 个运行中")
                    } else {
                        format!("{tab_total} tabs in this pane, {active_cnt} active")
                    })
                    .gap(4.0)
                    .height(20.0)
                    .pad_x(6.0)
                    .radius(5.0)
                    .background(theme.muted.alpha(0.5)),
            );
            parts.push(symbol(
                theme,
                "arrow.left.arrow.right",
                self.say("互换分屏", "Swap split panes"),
                on(Desk::swap_split_groups),
            ));
            let is_max = self.stage.maximized_group.as_deref() == Some(group);
            let g_max = group.to_owned();
            parts.push(symbol(
                theme,
                if is_max {
                    "arrow.down.right.and.arrow.up.left"
                } else {
                    "arrow.up.left.and.arrow.down.right"
                },
                if is_max {
                    self.say("还原分屏", "Restore split pane")
                } else {
                    self.say("最大化此分屏", "Maximize this pane")
                },
                on(move |desk| desk.toggle_maximize_group(&g_max)),
            ));
        }
        parts.push(
            space()
                .drags_window()
                .on_menu(menu(|desk| desk.dock_tools_menu())),
        );
        if ends.1 {
            parts.extend(self.dock_tools_buttons(group));
        }
        if ends.1 && !self.side.shown {
            parts.push(self.side_button("显示右侧栏", "Show the panel"));
        }
        row(parts)
            .key(format!("strip-{group}"))
            .height(HEADER)
            .gap(3.0)
            .pad_x(6.0)
            .background(theme.background)
    }

    fn tab(&self, tab: &Tab, group: &str, shown: bool, current: bool) -> Element {
        let theme = &self.theme;
        let sign = if tab.pinned {
            icon("pin", 13.0, theme.muted_foreground)
        } else {
            self.tab_sign(tab, 13.0, kind_sign(&tab.kind))
        };
        let color = if shown {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        let title = self.tab_title(tab);
        let own = || tab.id.clone();
        let strength = match (theme.dark, current) {
            (true, true) => 0.75,
            (true, false) => 0.4,
            (false, true) => 1.0,
            (false, false) => 0.6,
        };
        let (load, carried) = (Load::Tab(own()), title.clone());
        let faint = if self.is_carried(&load) { 0.4 } else { 1.0 };
        let is_page = tab.kind == "browser";
        let is_naming = self.naming.as_ref().is_some_and(|it| it.tab == tab.id);
        let unread = !is_naming
            && matches!(tab.kind.as_str(), "terminal" | "agent-session")
            && (self
                .agent_of(tab)
                .is_some_and(|it| it.is_news() && it.work == super::agents::Work::Done)
                || tab.pane_keys().iter().any(|p| self.rang.contains(p)));
        let amber = Rgba::hex(if theme.dark { 0xfbbf24 } else { 0xf59e0b });
        let mut parts = Vec::new();
        if unread {
            let bell_hint = self.say("未读的智能体完成", "Unread agent completion");
            parts.push(icon("bell.fill", 11.0, amber).hint(bell_hint));
        }
        parts.push(sign);
        parts.push(self.tab_name(tab, &title, color));
        let _ = is_page;
        let small = |sign: Element, name: String, hint: &str, act: Handler<Click>| {
            row([sign])
                .name(name)
                .hint(hint)
                .justify(Align::Center)
                .size(18.0, 18.0)
                .radius(5.0)
                .hover(theme.accent)
                .on_click(act)
        };
        if self.expanded.as_ref().is_some_and(|it| it.0 == tab.id) {
            let hint = self.say("还原窗格", "Restore the panes");
            let sign = "arrow.down.right.and.arrow.up.left";
            let sign = icon(sign, 9.0, theme.muted_foreground);
            let act = on(Self::toggle_expanded);
            parts.push(small(sign, format!("restore {title}"), hint, act));
        }
        let close = if self.is_unsaved(tab) {
            icon("circle.fill", 7.0, theme.foreground)
        } else {
            icon("xmark", 9.0, theme.muted_foreground)
        };
        let (closed, middle, opened) = (own(), own(), own());
        let hint = self.say("关闭标签", "Close tab");
        let act = on(move |desk: &mut Self| desk.close_tab(&closed));
        parts.push(small(close, format!("close {title}"), hint, act));
        let (group, pinned, preview) = (group.to_owned(), tab.pinned, tab.preview);
        let mut made = row(parts)
            .key(format!("tab-{}", tab.id))
            .name(format!("tab {title}"))
            .hint(self.tab_hint(tab, &title))
            .gap(6.0)
            .height(26.0)
            .max_width(WIDEST)
            .pad(0.0, 4.0, 0.0, 9.0)
            .radius(7.0)
            .background_if(shown, theme.accent.alpha(strength))
            .background_if(!shown && unread, amber.alpha(0.12))
            .hover(theme.accent.alpha(0.6))
            .opacity(faint)
            .on_click(hears(move |desk: &mut Self, click: Click| {
                desk.show_tab(&group, &opened);
                if click.count > 1 {
                    desk.tab_clicked_twice(&opened, preview);
                }
            }))
            .on_middle(on(move |desk| {
                // Pinned tabs only close when that is what was clicked.
                if !pinned {
                    desk.close_tab(&middle);
                }
            }))
            .on_drag(hears(move |desk: &mut Self, drag| {
                desk.carry(load.clone(), &carried, drag);
            }));
        if let Some(color) = tab.color {
            let line = row([]).height(2.0).radius(1.0).background(color).place(
                None,
                Some(8.0),
                Some(1.0),
                Some(8.0),
            );
            made = made.with(line);
        }
        let menu_tab = own();
        made.on_menu(menu(move |desk| desk.tab_menu(&menu_tab)))
    }

    /// What a tab says when the pointer rests on it: all of its name, and what else there is to know.
    fn tab_hint(&self, tab: &Tab, title: &str) -> String {
        if matches!(tab.kind.as_str(), "editor" | "diff") {
            return tab.entity.clone();
        }
        let agent = tab.agent.as_deref().or(self.started(tab));
        match agent.map(super::agents::name) {
            Some(name) if name != title => format!("{title}\n{name}"),
            _ => title.to_owned(),
        }
    }

    // ---- naming ----

    /// Its name, or a field to write another one in.
    fn tab_name(&self, tab: &Tab, title: &str, color: Rgba) -> Element {
        let naming = self.naming.as_ref().filter(|it| it.tab == tab.id);
        let Some(naming) = naming else {
            let mut name = span(title);
            // The next file that is only looked at takes its place.
            name.italic = tab.preview;
            return spans(vec![name], 13.0, color).shrink();
        };
        let mut name = typed(&self.theme, &naming.text, title);
        name.focused = true;
        name.changed = Some(hears(|desk: &mut Self, text| {
            if let Some(naming) = &mut desk.naming {
                naming.text = text;
            }
        }));
        name.blurred = Some(hears(|desk: &mut Self, ()| desk.finish_naming()));
        name.key = Some(Rc::new(|key| {
            match key {
                Key::Enter { .. } => super::enter(Self::finish_naming),
                Key::Escape => super::enter(|desk| {
                    desk.naming = None;
                    desk.want_keys();
                }),
                _ => return false,
            }
            true
        }));
        field(name).name("tab name").key("tab name").width(130.0)
    }

    fn tab_clicked_twice(&mut self, tab: &str, preview: bool) {
        if preview {
            let workspace = self.workspace.clone();
            let keep = json!({ "type": "promotePreviewTab", "workspace": workspace, "tabId": tab });
            return self.command(keep);
        }
        self.name_tab(tab);
    }

    /// Lets the user write another name right in the tab.
    pub(super) fn name_tab(&mut self, tab: &str) {
        let room = self.workspace.as_ref().and_then(|it| self.rooms.get(it));
        let Some(known) = room.and_then(|it| it.tabs.get(tab)) else {
            return;
        };
        // Files go by their own names.
        if matches!(known.kind.as_str(), "editor" | "diff") {
            return;
        }
        let text = self.tab_title(known);
        // The click that began this wanted the keyboard for what is in the tab.
        self.focus_wanted = None;
        self.naming = Some(Naming {
            tab: tab.to_owned(),
            text,
        });
    }

    fn finish_naming(&mut self) {
        let Some(Naming { tab, text }) = self.naming.take() else {
            return;
        };
        self.want_keys();
        self.give_tab_name(&tab, text.trim());
    }
}
