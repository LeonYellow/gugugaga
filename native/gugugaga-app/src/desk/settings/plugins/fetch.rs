//! Getting plugins from the lists, and newer ones when there are some. Each is read first, and then
//! exactly that is installed. None of them runs any code.

use serde_json::{json, Value};
use std::collections::VecDeque;

use super::super::written;
use crate::desk::parts::*;
use crate::desk::Desk;

/// Updates that are done one after the other.
#[derive(Default)]
pub struct Round {
    next: VecDeque<String>,
    done: Vec<String>,
    failed: Vec<String>,
    /// There is one at the moment.
    pub is_on: bool,
}

/// `host/owner/repo` of an address, for people.
fn place_of(url: &str) -> String {
    let url = url.trim_end_matches('/').trim_end_matches(".git");
    let url = url.split_once("://").map_or(url, |it| it.1);
    let url = url.rsplit_once('@').map_or(url, |it| it.1);
    url.replacen(':', "/", 1)
}

impl Desk {
    /// Lets the user see who made something before it is installed. Return is not enough for that.
    pub(super) fn ask_for_trust(
        &mut self,
        who: &str,
        facts: String,
        go: impl Fn(&mut Self) + 'static,
    ) {
        let title = if self.chinese {
            format!("确认你信任 {who}")
        } else {
            format!("Make sure you trust {who}")
        };
        let action = self.say("安装", "Install");
        let mut dialog = Dialog::new(&title, action, move |desk, _| go(desk));
        dialog.detail = self
            .say(
                "它不是咕咕嘎嘎自带的。咕咕嘎嘎只读它里面的主题、图标和语法，不运行它的代码。",
                "It is not one of ours. Only its themes, icons and syntaxes are read, and none of its code runs.",
            )
            .into();
        dialog.script = Some(facts);
        self.open_dialog(dialog);
    }

    fn plugin_failed(&mut self, key: &str, error: &str) {
        let said = self.plugin_trouble(error);
        let own = &mut self.settings_view.plugins;
        own.busy.remove(key);
        own.failed.insert(key.to_owned(), said);
        self.load_plugins();
    }

    fn listing_of(&self, key: &str) -> Option<&Value> {
        let offered = &self.settings_view.plugins.offered;
        offered.iter().find(|it| it["pluginKey"] == key)
    }

    /// Reads what a plugin holds, asks about it unless it is ours, and installs that.
    pub(super) fn install_plugin(&mut self, key: &str, list: &str) {
        let own = &mut self.settings_view.plugins;
        if !own.busy.insert(key.to_owned()) {
            return;
        }
        own.failed.remove(key);
        let own = key.to_owned();
        let request = json!({ "marketplaceSourceId": list, "pluginKey": key });
        let read = "plugins:previewMarketplacePlugin";
        self.client.ask(read, vec![request], move |desk, shown| {
            let shown = match shown {
                Ok(shown) => shown,
                Err(error) => return desk.plugin_failed(&own, &error),
            };
            let listed = desk.listing_of(&own).map(|it| it["release"].clone());
            let is_same = listed.is_none_or(|it| it["contentHash"] == shown["contentHash"]);
            if !is_same {
                return desk.plugin_failed(&own, "changed after preview");
            }
            if shown["official"] == true {
                return desk.install_shown(&own, &shown, false);
            }
            desk.settings_view.plugins.busy.remove(&own);
            desk.trust_shown(&own, &shown, false);
        });
    }

    fn trust_shown(&mut self, key: &str, shown: &Value, is_update: bool) {
        let place = place_of(&written(&shown["source"]["url"]));
        let publisher = key.split('.').next().unwrap_or_default();
        let who = place.split('/').nth(1).unwrap_or(publisher).to_owned();
        let facts = [
            (self.say("发布者", "Publisher"), publisher.to_owned()),
            (self.say("仓库", "Repository"), place),
            (self.say("目录", "List"), written(&shown["marketplaceName"])),
        ];
        let facts = facts.map(|it| format!("{}  {}", it.0, it.1)).join("\n");
        let (own, shown) = (key.to_owned(), shown.clone());
        if self.is_covered() {
            // Somebody writes something else by now, which the question would take away.
            let name = self.name_of_plugin(key);
            let said = if self.chinese {
                format!("“{name}”要你确认以后才安装")
            } else {
                format!("“{name}” is installed once you agree to it")
            };
            let title = self.say("看看…", "Look…");
            let look = on(move |desk: &mut Self| desk.trust_shown(&own, &shown, is_update));
            return self.warn(said, Some((title.into(), look)));
        }
        self.ask_for_trust(&who, facts, move |desk| {
            desk.close_dialog();
            desk.settings_view.plugins.busy.insert(own.clone());
            desk.install_shown(&own, &shown, is_update);
        });
    }

    /// Installs what was read.
    fn install_shown(&mut self, key: &str, shown: &Value, is_update: bool) {
        let request = json!({
            "marketplaceSourceId": shown["marketplaceSourceId"], "pluginKey": key,
            "marketplaceCommit": shown["marketplaceCommit"], "resolvedCommit": shown["resolvedCommit"],
            "expectedFingerprint": shown["consentFingerprint"], "enableIfData": true,
        });
        let install = "plugins:installMarketplacePlugin";
        let own = key.to_owned();
        self.client.ask(install, vec![request], move |desk, told| {
            let told = told.unwrap_or_else(|error| json!({ "ok": false, "error": error }));
            let error = (told["ok"] == false).then(|| written(&told["error"]));
            if is_update {
                return desk.updated(&own, error);
            }
            if let Some(error) = error {
                return desk.plugin_failed(&own, &error);
            }
            desk.settings_view.plugins.busy.remove(&own);
            desk.load_plugins();
            desk.load_looks();
            desk.welcome_plugin(&own);
        });
    }

    /// Puts a new plugin to use, or says that it is there if there is nothing to see of it.
    fn welcome_plugin(&mut self, key: &str) {
        let listing = self.listing_of(key).cloned().unwrap_or_default();
        let name = self.plugin_text(&listing, "name");
        let own = key.to_owned();
        let kinds = super::kinds_of(&listing);
        if kinds.iter().any(|it| *it != "syntax") {
            return self.wear(&own);
        }
        let types = listing["release"]["fileTypes"].as_array();
        let types = types.into_iter().flatten().filter_map(Value::as_str);
        let types: Vec<String> = types.take(3).map(|it| format!(".{it}")).collect();
        let types = types.join(self.say("、", ", "));
        self.tell(
            match (types.is_empty(), self.chinese) {
                (true, true) => format!("“{name}”装好了"),
                (true, false) => format!("“{name}” is installed"),
                (false, true) => format!("“{name}”装好了，{types} 文件现在有颜色了"),
                (false, false) => format!("“{name}” is installed. {types} files have colours now"),
            },
            None,
        );
    }

    // ---- newer ones ----

    /// What the list of a plugin has that is newer, if this app can use it.
    pub(super) fn update_of<'a>(&self, plugin: &'a Value) -> Option<&'a Value> {
        let update = Some(&plugin["update"]).filter(|it| it.is_object())?;
        update["needs"].is_null().then_some(update)
    }

    /// Those that can be updated without a question.
    pub(super) fn plain_updates(&self) -> Vec<String> {
        let all = self.settings_view.plugins.installed.iter();
        let all = all.filter(|it| self.update_of(it).is_some_and(|it| it["moved"] != true));
        all.map(|it| written(&it["pluginKey"])).collect()
    }

    pub(super) fn update_plugins(&mut self, keys: Vec<String>) {
        let own = &mut self.settings_view.plugins;
        if own.round.is_on {
            own.round.next.extend(keys);
            return;
        }
        own.round = Round {
            next: keys.into(),
            is_on: true,
            ..Round::default()
        };
        self.update_next();
    }

    fn update_next(&mut self) {
        let Some(key) = self.settings_view.plugins.round.next.pop_front() else {
            return self.end_round();
        };
        let own = &mut self.settings_view.plugins;
        own.busy.insert(key.clone());
        own.failed.remove(&key);
        let request = json!({ "pluginKey": key });
        let read = "plugins:previewMarketplaceUpdate";
        self.client.ask(read, vec![request], move |desk, shown| {
            let shown = match shown {
                Ok(shown) => shown,
                Err(error) => return desk.updated(&key, Some(error)),
            };
            if shown["repositoryMoved"] == true {
                // Somebody else may have it now, which only the user can judge.
                let own = &mut desk.settings_view.plugins;
                own.busy.remove(&key);
                desk.trust_shown(&key, &shown, true);
                return desk.update_next();
            }
            desk.install_shown(&key, &shown, true);
        });
    }

    fn updated(&mut self, key: &str, error: Option<String>) {
        let name = self.name_of_plugin(key);
        let said = error.map(|it| self.plugin_trouble(&it));
        let own = &mut self.settings_view.plugins;
        own.busy.remove(key);
        match said {
            Some(said) => {
                own.failed.insert(key.to_owned(), said);
                own.round.failed.push(name);
            }
            None => own.round.done.push(name),
        }
        self.update_next();
    }

    fn end_round(&mut self) {
        let round = std::mem::take(&mut self.settings_view.plugins.round);
        self.load_plugins();
        self.load_looks();
        self.tell_of_updates(&round.done);
        if !round.failed.is_empty() {
            let names = round.failed.join(self.say("、", ", "));
            let said = if self.chinese {
                format!("没有更新：{names}")
            } else {
                format!("Not updated: {names}")
            };
            self.warn(said, None);
        }
    }

    pub(super) fn name_of_plugin(&self, key: &str) -> String {
        let all = self.settings_view.plugins.installed.iter();
        let mut all = all.chain(&self.settings_view.plugins.offered);
        let found = all.find(|it| it["pluginKey"] == key);
        found.map_or_else(|| key.to_owned(), |it| self.plugin_text(it, "name"))
    }

    /// Says which plugins are newer now.
    fn tell_of_updates(&mut self, names: &[String]) {
        let said = match (names, self.chinese) {
            ([], _) => return,
            ([one], true) => format!("“{one}”更新好了"),
            ([one], false) => format!("“{one}” is up to date now"),
            (all, true) => format!("更新了 {} 个插件", all.len()),
            (all, false) => format!("{} plugins are up to date now", all.len()),
        };
        self.tell(said, None);
    }

    /// Some were updated in the background.
    pub(in crate::desk) fn hear_plugin_updates(&mut self, news: &Value) {
        let all = news["updated"].as_array().into_iter().flatten();
        let names: Vec<String> = all.map(|it| written(&it["name"])).collect();
        self.tell_of_updates(&names);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_a_repository() {
        for url in [
            "https://github.com/acme/dusk.git",
            "git@github.com:acme/dusk",
            "ssh://git@github.com/acme/dusk/",
        ] {
            assert_eq!(place_of(url), "github.com/acme/dusk");
        }
    }
}
