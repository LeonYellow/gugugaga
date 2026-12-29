//! A file nothing here knows the colours of may have a plugin that does. A thin bar over the file says
//! so, once for every kind of file, until the user has decided.

use gugugaga_kit::code;
use gugugaga_kit::element::*;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

use super::{Content, Document};
use crate::desk::parts::*;
use crate::desk::Desk;

/// How many kinds of files are remembered that the user wants no plugins for.
const REFUSED: usize = 256;

struct Offer {
    key: String,
    name: String,
}

#[derive(Default)]
pub struct Advice {
    /// What there is for files with an ending, if anything.
    known: HashMap<String, Option<Offer>>,
    /// Endings the user wants to hear nothing of until the app is opened again.
    later: HashSet<String>,
}

/// The ending of a file's name, if a plugin could name it.
fn ending(path: &str) -> Option<String> {
    let name = path.rsplit('/').next()?;
    let (before, ending) = name.rsplit_once('.')?;
    let ending = ending.to_lowercase();
    let fits = |it: char| it.is_ascii_alphanumeric() || matches!(it, '+' | '_' | '-');
    let is_one = ending.starts_with(|it: char| it.is_ascii_alphanumeric())
        && ending.len() <= 16
        && ending.chars().all(fits);
    (is_one && !before.is_empty()).then_some(ending)
}

impl Desk {
    /// The ending of a file nobody here can show in colour, or at all.
    fn strange_ending(&self, document: &Document) -> Option<String> {
        let ending = ending(&document.path)?;
        let is_strange = match document.content {
            Content::Editor(_) => {
                code::name(&ending).is_empty() && code::offered(&document.path).is_none()
            }
            Content::Other(_) => true,
            _ => false,
        };
        is_strange.then_some(ending)
    }

    /// Finds out once whether there is a plugin for the file in front of the user.
    pub(in crate::desk) fn follow_advice(&mut self) {
        let document = self.current_document();
        let Some(ending) = document.and_then(|it| self.strange_ending(it)) else {
            return;
        };
        if self.advice.known.contains_key(&ending) {
            return;
        }
        self.advice.known.insert(ending.clone(), None);
        let asked = vec![json!(ending), json!("open")];
        let suggest = "plugins:suggestForFileType";
        self.client.ask(suggest, asked, move |desk, found| {
            let found = found.unwrap_or_default();
            let text = |name: &str| found[name].as_str().map(ToOwned::to_owned);
            match (text("pluginKey"), text("name")) {
                (Some(key), Some(name)) => {
                    let offer = Some(Offer { key, name });
                    desk.advice.known.insert(ending, offer);
                }
                _ => desk.unchanged = true,
            }
        });
    }

    /// Plugins or the user's choices are others now.
    pub(in crate::desk) fn forget_advice(&mut self) {
        self.advice.known.clear();
    }

    pub(super) fn advice_bar(&self, document: &Document) -> Option<Element> {
        let theme = &self.theme;
        let ending = self.strange_ending(document)?;
        let offer = self.advice.known.get(&ending)?.as_ref()?;
        if self.advice.later.contains(&ending) {
            return None;
        }
        let name = self.name_of_offer(&offer.name);
        let said = if self.chinese {
            format!("有插件能给 .{ending} 文件上色：{name}")
        } else {
            format!("There is a plugin for .{ending} files: {name}")
        };
        let key = offer.key.clone();
        let look = on(move |desk: &mut Self| desk.show_plugin(&key));
        let own = ending.clone();
        let later = on(move |desk: &mut Self| {
            desk.advice.later.insert(own.clone());
        });
        let own = ending.clone();
        let never = on(move |desk: &mut Self| {
            let refused = desk.settings["pluginDismissedFileTypes"].as_array();
            let mut refused: Vec<Value> = refused.cloned().unwrap_or_default();
            refused.retain(|it| *it != own.as_str());
            refused.push(json!(own));
            let extra = refused.len().saturating_sub(REFUSED);
            refused.drain(..extra);
            desk.change_settings(json!({ "pluginDismissedFileTypes": refused }));
            desk.forget_advice();
        });
        let never_said = if self.chinese {
            format!("不再为 .{ending} 推荐")
        } else {
            format!("Never for .{ending}")
        };
        let quiet = |title: &str, act| button(theme, title, Kind::Quiet, act).height(24.0);
        Some(
            row([
                icon("puzzlepiece", 13.0, theme.muted_foreground),
                words(said, 12.5, theme.foreground).lines(2).grow(),
                button(
                    theme,
                    self.say("看看插件", "Show Plugin"),
                    Kind::Secondary,
                    look,
                )
                .height(24.0),
                quiet(self.say("暂时不用", "Not Now"), later),
                quiet(&never_said, never),
            ])
            .key("advice")
            .name("advice")
            .gap(8.0)
            .pad(6.0, 10.0, 6.0, 14.0)
            .background(theme.accent.alpha(0.5)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_ending_of_a_name() {
        for (path, wanted) in [
            ("/a/b/main.GLEAM", Some("gleam")),
            ("/a/x.tar.gz", Some("gz")),
            ("/a/.env", None),
            ("/a/Makefile", None),
            ("/a.b/c", None),
            ("/a/what.a b", None),
            ("/a/x.", None),
        ] {
            assert_eq!(ending(path).as_deref(), wanted, "{path}");
        }
    }
}
