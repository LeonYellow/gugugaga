//! Hands files and words to the agent the user works with, in its chat or its terminal.

use gugugaga_kit::native::Native;

use super::model::Tab;
use super::Desk;

/// Who gets them.
pub(super) enum Receiver {
    Chat(String),
    Pane(String),
}

impl Desk {
    fn receives(&self, tab: &Tab) -> Option<Receiver> {
        if tab.kind == "agent-session" {
            return Some(Receiver::Chat(tab.entity.clone()));
        }
        // A shell alone has no use for them, but an agent in it does.
        let mut panes = tab.panes.keys();
        let agent = panes.find(|leaf| self.agents.contains_key(&format!("{}:{leaf}", tab.id)));
        let started = tab.started().and(tab.first_pane());
        let leaf = agent.map(String::as_str).or(started)?;
        Some(Receiver::Pane(leaf.to_owned()))
    }

    /// The agent the user was with last in this workspace: one in sight, if there is any.
    pub(super) fn receiver(&self) -> Option<(String, String, Receiver)> {
        let workspace = self.workspace.as_deref()?;
        let room = self.rooms.get(workspace)?;
        let find = |tab: &Tab| {
            let group = room.group_of(&tab.id)?.to_owned();
            Some((group, tab.id.clone(), self.receives(tab)?))
        };
        let shown = room.groups.iter();
        let mut shown = shown.filter_map(|it| self.shown_tab(workspace, &it.0));
        let current = self.current_tab().and_then(find);
        let recent = || {
            let mut visits = self.tab_visits.iter().filter_map(|it| room.tabs.get(it));
            visits.find_map(find)
        };
        let any = || {
            let mut tabs = room.groups.iter().flat_map(|it| &it.1);
            tabs.find_map(|it| find(room.tabs.get(it)?))
        };
        current
            .or_else(|| shown.find_map(find))
            .or_else(recent)
            .or_else(any)
    }

    pub(super) fn takes_paths(&self) -> bool {
        self.receiver().is_some()
    }

    /// Gives files to the agent, by their whole paths, and shows it.
    pub(super) fn hand_over(&mut self, paths: &[String]) {
        let Some((group, tab, receiver)) = self.receiver() else {
            return;
        };
        self.side.has_keys = false;
        self.show_tab(&group, &tab);
        match receiver {
            Receiver::Chat(chat) => self.attach(&chat, paths),
            Receiver::Pane(leaf) => self.drop_files(&leaf, paths),
        }
    }

    /// Writes words where the user would write to the agent, and leaves it to them to send that.
    pub(super) fn hand_over_words(&mut self, words: &str) {
        let Some((group, tab, receiver)) = self.receiver() else {
            return;
        };
        self.side.has_keys = false;
        self.show_tab(&group, &tab);
        match receiver {
            Receiver::Chat(chat) => self.insert_in_chat(&chat, words),
            Receiver::Pane(leaf) => {
                if let Some(terminal) = self.terminals.get(&leaf) {
                    terminal.paste(&format!("{words} "));
                    terminal.focus();
                }
            }
        }
    }

    /// Copies the paths of the chosen files, or of the one in front.
    pub(super) fn copy_paths(&mut self, short: bool) {
        let mut paths = self.chosen_files();
        if paths.is_empty() {
            paths.extend(self.current_file());
        }
        let home = self.here();
        if let Some(home) = home.filter(|_| short) {
            for path in &mut paths {
                if let Some(inside) = home.inside(path) {
                    *path = inside.to_owned();
                }
            }
        }
        if !paths.is_empty() {
            gugugaga_kit::clipboard::write(&paths.join("\n"));
        }
    }
}
