//! Workspaces that git knows and nobody made here, such as those of Claude Code. They are not listed
//! until the user wants to see them, but they are told of once.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};

use super::model::Project;
use super::parts::*;
use super::Desk;
use crate::backend::now;

/// From so many on there is a field to look through them.
const MANY: usize = 10;

/// One of them.
#[derive(Clone, Debug, PartialEq)]
pub struct Stranger {
    id: String,
    name: String,
    path: String,
}

impl Stranger {
    pub fn read(value: &Value) -> Option<Self> {
        let is_one = value["ownership"] == "external" && value["visible"] == false;
        let text = |name: &str| value[name].as_str().map(ToOwned::to_owned);
        let path = text("path")?;
        let last = path.rsplit('/').next().unwrap_or_default().to_owned();
        is_one.then_some(Self {
            id: text("id")?,
            name: text("displayName")
                .filter(|it| !it.is_empty())
                .unwrap_or(last),
            path,
        })
    }

    /// Who made it, as far as its folder tells.
    fn maker(&self, root: &str) -> Option<&'static str> {
        let within = self.path.strip_prefix(root)?.trim_start_matches('/');
        const KNOWN: [(&str, &str); 3] = [
            (".claude/worktrees/", "Claude Code"),
            (".codex/worktrees/", "Codex"),
            (".gsd-workspaces/", "GSD"),
        ];
        KNOWN
            .iter()
            .find(|it| within.starts_with(it.0))
            .map(|it| it.1)
    }
}

/// What the user decided about them in a project.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Welcome {
    /// All of them are listed like the others.
    pub all: bool,
    /// Nobody is told of them any more.
    quiet: bool,
    /// Those the user was told of already.
    known: Vec<String>,
}

impl Welcome {
    pub fn read(value: &Value) -> Self {
        let known = value["externalWorktreeInboxBaselinePaths"].as_array();
        let known = known.into_iter().flatten().filter_map(Value::as_str);
        Self {
            all: value["externalWorktreeVisibility"] == "show",
            quiet: value["externalWorktreeDiscoverySuppressedAt"].is_number(),
            known: known.map(ToOwned::to_owned).collect(),
        }
    }
}

/// The list of those of one project.
#[derive(Default)]
pub struct Strangers {
    project: String,
    query: String,
}

impl Desk {
    fn strangers_in(&self, project: &str) -> &[Stranger] {
        self.strangers.get(project).map_or(&[], Vec::as_slice)
    }

    /// How many the user has not heard of yet.
    pub(super) fn new_strangers(&self, project: &Project) -> usize {
        let own = &project.welcome;
        if own.all || own.quiet {
            return 0;
        }
        let all = self.strangers_in(&project.id).iter();
        all.filter(|it| !own.known.contains(&it.path)).count()
    }

    pub(super) fn stranger_line(&self, project: &str, count: usize, inset: f64) -> Element {
        let theme = &self.theme;
        let said = if self.chinese {
            format!("别处建的工作区 {count} 个")
        } else {
            format!("{count} workspaces made elsewhere")
        };
        let (own, quiet) = (project.to_owned(), project.to_owned());
        let hint = self.say(
            "不列出来，也不再提它们",
            "Leave them out, and say no more of these",
        );
        row([
            icon("tray", 11.0, theme.muted_foreground),
            words(&said, 12.0, theme.muted_foreground).grow(),
            symbol(
                theme,
                "xmark",
                hint,
                on(move |desk: &mut Self| desk.dismiss_strangers(&quiet)),
            )
            .size(20.0, 20.0),
        ])
        .name("strangers")
        .hint(self.say("看看是哪些", "See which ones"))
        .gap(7.0)
        .pad(0.0, 8.0, 0.0, 24.0 + inset)
        .hover(theme.sidebar_accent)
        .on_click(on(move |desk| desk.open_strangers(&own)))
    }

    pub(super) fn stranger_item(&self, project: &Project) -> Option<Item> {
        let count = self.strangers_in(&project.id).len();
        if project.folder || (count == 0 && !project.welcome.all) {
            return None;
        }
        let own = project.id.clone();
        let title = self.say("别处建的工作区…", "Workspaces Made Elsewhere…");
        let open = item(title, move |desk| desk.open_strangers(&own));
        Some(open.symbol("tray").into())
    }

    fn open_strangers(&mut self, project: &str) {
        self.uncover();
        self.stranger_view = Some(Strangers {
            project: project.to_owned(),
            query: String::new(),
        });
    }

    /// The user took this one out of the sidebar, so nobody has to tell them that it is there.
    pub(super) fn expect_stranger(&mut self, project: &str, path: &str) {
        let found = self.projects.iter().find(|it| it.id == project);
        let mut known = found.map(|it| it.welcome.known.clone()).unwrap_or_default();
        if !known.iter().any(|it| it == path) {
            known.push(path.to_owned());
            let updates = json!({ "externalWorktreeInboxBaselinePaths": known });
            self.update_welcome(project, updates);
        }
    }

    fn update_welcome(&mut self, project: &str, updates: Value) {
        let mut all = self.projects.iter_mut();
        if let Some(own) = all.find(|it| it.id == project) {
            if let Some(all) = updates.get("externalWorktreeVisibility") {
                own.welcome.all = all == "show";
            }
            if let Some(at) = updates.get("externalWorktreeDiscoverySuppressedAt") {
                own.welcome.quiet = at.is_number();
            }
            if let Some(known) = updates["externalWorktreeInboxBaselinePaths"].as_array() {
                let known = known.iter().filter_map(Value::as_str);
                own.welcome.known = known.map(ToOwned::to_owned).collect();
            }
        }
        let request = json!({ "repoId": project, "updates": updates });
        let own = project.to_owned();
        self.client
            .ask("repos:update", vec![request], move |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                }
                desk.load_spaces(&own);
            });
    }

    /// The user knows of these. Only others are told of again.
    fn dismiss_strangers(&mut self, project: &str) {
        let found = self.projects.iter().find(|it| it.id == project);
        let mut known = found.map(|it| it.welcome.known.clone()).unwrap_or_default();
        for it in self.strangers_in(project) {
            if !known.contains(&it.path) {
                known.push(it.path.clone());
            }
        }
        self.update_welcome(
            project,
            json!({ "externalWorktreeInboxBaselinePaths": known }),
        );
    }

    /// Lists one of them like the others.
    fn welcome_stranger(&mut self, project: &str, id: &str) {
        let request = json!({ "worktreeId": id, "updates": { "imported": true } });
        let own = project.to_owned();
        self.client
            .ask("worktrees:updateMeta", vec![request], move |desk, done| {
                if let Err(error) = done {
                    desk.complain(error);
                }
                desk.load_spaces(&own);
            });
    }

    pub(super) fn stranger_layer(&self) -> Option<Element> {
        let view = self.stranger_view.as_ref()?;
        let project = self.projects.iter().find(|it| it.id == view.project)?;
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let all = self.strangers_in(&project.id);
        let title = self.say("别处建的工作区", "Workspaces Made Elsewhere");
        let told = match (project.welcome.all, all.len(), self.chinese) {
            (true, _, true) => format!("{} · 都列在侧栏里了", project.name),
            (true, _, false) => format!("{} · all are in the sidebar", project.name),
            (false, count, true) => format!("{} · {count} 个没有列出来", project.name),
            (false, count, false) => format!("{} · {count} are not listed", project.name),
        };
        let close = self.say("关闭", "Close");
        let head = row([
            column([
                words(title, 15.0, theme.foreground).semibold(),
                words(told, 12.5, quiet),
            ])
            .gap(3.0)
            .grow(),
            symbol(theme, "xmark", close, on(Self::uncover)),
        ])
        .align(Align::Start);
        let own = project.id.clone();
        let every = self.say("全部列在侧栏里", "List All of Them");
        let turn = switch(Switch {
            on: project.welcome.all,
            enabled: true,
            changed: Some(hears(move |desk: &mut Self, on: bool| {
                let shows = if on { "show" } else { "hide" };
                desk.update_welcome(
                    &own,
                    json!({
                        "externalWorktreeVisibility": shows,
                        "externalWorktreeDiscoverySuppressedAt": null,
                    }),
                );
            })),
        });
        let about = self.say(
            "用 git worktree、Claude Code 或别的程序建的，以后新建的也算",
            "Made with git worktree, Claude Code or another program, and those that come later",
        );
        let mut parts = vec![
            head,
            self.settings_part(
                "",
                vec![self.settings_row(every, about, vec![turn.name(every)])],
            ),
        ];
        if !project.welcome.all && all.len() >= MANY {
            let mut text = typed(
                theme,
                &view.query,
                self.say("按名称或位置找", "Find by name or place"),
            );
            text.changed = Some(hears(|desk: &mut Self, text| {
                if let Some(view) = &mut desk.stranger_view {
                    view.query = text;
                }
            }));
            parts.push(boxed(theme, field(text).name("find strangers")));
        }
        if !project.welcome.all {
            parts.push(self.stranger_rows(project, view));
        }
        let own = project.id.clone();
        let (quiet_now, title) = if project.welcome.quiet {
            (
                json!(null),
                self.say("有新的就告诉我", "Tell Me of New Ones"),
            )
        } else {
            (json!(now()), self.say("以后都不提", "Never Tell Me"))
        };
        let never = on(move |desk: &mut Self| {
            desk.update_welcome(
                &own,
                json!({ "externalWorktreeDiscoverySuppressedAt": quiet_now }),
            );
        });
        parts.push(row([
            button(theme, title, Kind::Quiet, never),
            space(),
            button(theme, close, Kind::Secondary, on(Self::uncover)),
        ]));
        let panel = column(parts).width(560.0).gap(14.0).padding(18.0);
        Some(floating(theme, "strangers list", panel))
    }

    fn stranger_rows(&self, project: &Project, view: &Strangers) -> Element {
        let theme = &self.theme;
        let wanted = view.query.trim().to_lowercase();
        let all = self.strangers_in(&project.id).iter();
        let all: Vec<&Stranger> = all
            .filter(|it| {
                let text = format!("{} {}", it.name, it.path).to_lowercase();
                wanted.split_whitespace().all(|word| text.contains(word))
            })
            .collect();
        let mut makers: Vec<Option<&str>> = Vec::new();
        for it in &all {
            let maker = it.maker(&project.path);
            if !makers.contains(&maker) {
                makers.push(maker);
            }
        }
        // Those nobody can be named for come last.
        makers.sort_by_key(|it| (it.is_none(), *it));
        let show = self.say("列出来", "List It");
        let parts = makers.into_iter().map(|maker| {
            let title = maker.unwrap_or(self.say("其他位置", "Elsewhere"));
            let of = all.iter().filter(|it| it.maker(&project.path) == maker);
            let rows = of.map(|it| {
                let (own, id) = (project.id.clone(), it.id.clone());
                let act = on(move |desk: &mut Self| desk.welcome_stranger(&own, &id));
                let act = button(theme, show, Kind::Secondary, act).height(26.0);
                let within = it.path.strip_prefix(&project.path);
                let place = within.map(|it| it.trim_start_matches('/').to_owned());
                let place = place.unwrap_or_else(|| self.short_path(&it.path));
                let act = act.name(format!("{show} {}", it.name));
                self.settings_row(&it.name, &place, vec![act])
            });
            self.settings_part(title, rows.collect())
        });
        let mut parts: Vec<Element> = parts.collect();
        if parts.is_empty() {
            let none = if wanted.is_empty() {
                self.say("没有别处建的工作区", "None were made elsewhere")
            } else {
                self.say("没有找到", "Nothing found")
            };
            parts.push(words(none, 13.0, theme.muted_foreground));
        }
        let most = (self.size.height * 0.5).max(160.0);
        scroll([column(parts).gap(12.0)]).up_to(most)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_who_made_them() {
        let of = |path: &str, ownership: &str, visible: bool| {
            Stranger::read(&json!({
                "id": format!("p::{path}"), "path": path, "displayName": "",
                "ownership": ownership, "visible": visible,
            }))
        };
        let one = of("/r/.claude/worktrees/fix", "external", false).unwrap();
        assert_eq!(
            (one.name.as_str(), one.maker("/r")),
            ("fix", Some("Claude Code"))
        );
        let other = of("/tmp/x", "external", false).unwrap();
        assert_eq!(other.maker("/r"), None);
        assert_eq!(of("/r/a", "external", true), None);
        assert_eq!(of("/r/a", "gugugaga-managed", false), None);
    }
}
