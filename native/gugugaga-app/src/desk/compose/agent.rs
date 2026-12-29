//! Which agent begins in a new workspace, on which model, and whether in a chat or in a terminal.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use std::rc::Rc;

use super::Draft;
use crate::backend::takes_model;
use crate::desk::agents::{self, Runs};
use crate::desk::parts::*;
use crate::desk::settings::{ChangeModel, Offer};
use crate::desk::Desk;

impl Desk {
    /// Learns which models the chosen agent has, unless that is known.
    pub(super) fn ready_agent(&mut self) {
        let agent = self.draft.as_ref().and_then(|it| it.agent.clone());
        if let Some(agent) = agent {
            self.need_models(&agent);
        }
    }

    pub(super) fn agent_choices(&self, draft: &Draft) -> Element {
        let mut parts = vec![self.agent_chooser(draft)];
        if let Some(agent) = &draft.agent {
            let in_chat = self.opens_chat(agent, &draft.runs);
            if self.has_models(agent) && (in_chat || takes_model(agent)) {
                let now = (draft.runs.model.clone(), draft.runs.effort.clone());
                let change: Rc<ChangeModel> = Rc::new(|desk, name, value| {
                    desk.edit_draft(|it| match name {
                        // Another one may know other ways to think.
                        "model" => (it.runs.model, it.runs.effort) = (value, None),
                        _ => it.runs.effort = value,
                    });
                });
                parts.extend(self.model_choosers(agent, now, Offer::Once, &change));
            }
            if self.chatting.contains(agent) {
                parts.push(self.surface_chooser(in_chat));
            }
        }
        row(parts).gap(8.0)
    }

    fn agent_chooser(&self, draft: &Draft) -> Element {
        let theme = &self.theme;
        let nothing = self.say("只开终端", "Only a Terminal");
        let shown = match &draft.agent {
            Some(agent) => vec![
                agents::sign(theme, agent, 14.0),
                words(agents::name(agent), 12.5, theme.foreground).shrink(),
            ],
            None => vec![
                icon("terminal", 13.0, theme.muted_foreground),
                words(nothing, 12.5, theme.foreground).shrink(),
            ],
        };
        let items = menu(move |desk| {
            let chosen = desk.draft.as_ref().and_then(|it| it.agent.clone());
            let choice = |kind: Option<String>, title: String| {
                let is_it = chosen == kind;
                let choose = item(title, move |desk| {
                    desk.edit_draft(|it| {
                        if it.agent != kind {
                            it.agent.clone_from(&kind);
                            it.runs = Runs::default();
                        }
                    });
                    desk.ready_agent();
                });
                choose.checked(is_it)
            };
            let installed = desk.installed.iter();
            let mut items: Vec<Item> = installed
                .map(|kind| {
                    let title = agents::name(kind);
                    let choose = choice(Some(kind.clone()), title);
                    choose.art(agents::art(kind)).into()
                })
                .collect();
            if !items.is_empty() {
                items.push(Item::Line);
            }
            items.push(choice(None, nothing.into()).symbol("terminal").into());
            items
        });
        chooser(theme, "agent of the new workspace", shown, items)
    }

    fn surface_chooser(&self, in_chat: bool) -> Element {
        let theme = &self.theme;
        let ways = [
            (true, "bubble.left", self.say("聊天", "Chat")),
            (false, "terminal", self.say("终端", "Terminal")),
        ];
        let now = ways[usize::from(!in_chat)];
        let shown = vec![
            icon(now.1, 12.0, theme.muted_foreground),
            words(now.2, 12.5, theme.foreground).shrink(),
        ];
        let items = move || {
            let ways = ways.into_iter();
            ways.map(|(chat, sign, title)| {
                let choose = item(title, move |desk| {
                    desk.edit_draft(|it| it.runs.in_chat = Some(chat));
                });
                choose.symbol(sign).checked(chat == in_chat).into()
            })
            .collect()
        };
        chooser(theme, "where the agent opens", shown, Rc::new(items))
    }
}
