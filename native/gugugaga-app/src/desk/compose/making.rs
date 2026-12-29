//! Workspaces that are on their way. Git may take its time, so nobody waits for it in a dialog: each
//! has a row in the sidebar, and the middle of the window says how far it is.

use gugugaga_kit::element::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

use super::super::chat::page::duration;
use super::super::parts::*;
use super::super::sidebar::STEP;
use super::super::{Desk, Mode};
use super::Draft;
use crate::backend::new_id;

const SECOND: Duration = Duration::from_secs(1);

pub struct Making {
    pub id: String,
    draft: Draft,
    since: Instant,
    error: Option<String>,
    /// The project wants to be asked whether its setup script runs.
    asks: bool,
    /// Nobody wants it any more, so it goes again as soon as it is there.
    given_up: bool,
}

impl Making {
    fn is_on_its_way(&self) -> bool {
        self.error.is_none() && !self.asks
    }
}

#[derive(Default)]
pub struct Makings {
    all: Vec<Making>,
    /// The one the user looks at, and where they were before.
    watched: Option<String>,
    pub before: Option<String>,
}

impl Makings {
    pub fn is_watched(&self) -> bool {
        self.watched.is_some()
    }

    /// The user went somewhere else.
    pub fn leave(&mut self) {
        self.watched = None;
    }

    fn get(&mut self, id: &str) -> Option<&mut Making> {
        self.all.iter_mut().find(|it| it.id == id)
    }
}

impl Desk {
    pub(super) fn begin_making(&mut self, draft: Draft, watch: bool) {
        let making = Making {
            id: new_id(),
            draft,
            since: Instant::now(),
            error: None,
            asks: false,
            given_up: false,
        };
        let id = making.id.clone();
        self.makings.all.push(making);
        if watch {
            self.watch_making(&id);
        }
        self.send_making(&id);
    }

    fn send_making(&mut self, id: &str) {
        let Some(making) = self.makings.get(id) else {
            return;
        };
        (making.since, making.error, making.asks) = (Instant::now(), None, false);
        let (channel, mut request) = making.draft.request();
        request["creationId"] = json!(id);
        let own = id.to_owned();
        self.client.ask(channel, vec![request], move |desk, made| {
            desk.making_ended(&own, made);
        });
        self.count_on(id.to_owned());
    }

    /// Shows how long it takes, for as long as it does.
    fn count_on(&self, id: String) {
        self.later(SECOND, move |desk| {
            let is_seen =
                desk.mode == Mode::Workspace && desk.makings.watched.as_ref() == Some(&id);
            desk.unchanged = !is_seen;
            if desk.makings.get(&id).is_some_and(|it| it.is_on_its_way()) {
                desk.count_on(id);
            }
        });
    }

    fn making_ended(&mut self, id: &str, made: Result<Value, String>) {
        let Some(at) = self.makings.all.iter().position(|it| it.id == id) else {
            return;
        };
        let is_wanted = self.makings.watched.as_deref() == Some(id);
        let is_seen = is_wanted && self.mode == Mode::Workspace;
        let error = match made {
            Ok(made) => {
                let making = self.makings.all.remove(at);
                if making.given_up {
                    return self.unmake(&made);
                }
                return self.workspace_made(&made, &making.draft, (is_wanted, is_seen));
            }
            Err(error) => error,
        };
        if self.makings.all[at].given_up {
            self.makings.all.remove(at);
            return;
        }
        let making = &mut self.makings.all[at];
        making.asks = error.contains("Setup decision required");
        making.error = (!making.asks).then_some(error);
        if !is_seen {
            let name = self.name_of_making(&self.makings.all[at]);
            let said = if self.chinese {
                format!("工作区“{name}”没有建成")
            } else {
                format!("The workspace “{name}” was not made")
            };
            let (own, look) = (id.to_owned(), self.say("看看", "Look"));
            let look = (
                look.into(),
                on(move |desk: &mut Self| desk.watch_making(&own)),
            );
            self.warn(said, Some(look));
        }
    }

    /// Takes back what was made for somebody who does not want it any more. Nobody was in there yet.
    fn unmake(&mut self, made: &Value) {
        if let Some(id) = made["folderWorkspace"]["id"].as_str() {
            let request = json!({ "folderWorkspaceId": id, "runHooks": false });
            return self.client.tell("folderWorkspaces:delete", request);
        }
        let own = made["worktree"]["id"].clone();
        let head = made["worktree"]["head"].clone();
        // Nobody can begin to work in it while it goes.
        let id = own.as_str().unwrap_or_default().to_owned();
        self.leaving.insert(id.clone());
        let request = json!({
            "worktreeId": own, "force": true, "skipArchive": true,
            "deleteBranch": made["branchCreated"] == true,
        });
        self.client
            .ask("worktrees:remove", vec![request], move |desk, done| {
                desk.leaving.remove(&id);
                let done = match done {
                    Ok(done) => done,
                    Err(error) => return desk.complain(error),
                };
                // Git keeps a branch it knows nothing of, even one without commits of its own.
                let kept = &done["preservedBranch"];
                if kept["branchName"].is_string() && kept["head"] == head {
                    let request = json!({ "worktreeId": own, "branchName": kept["branchName"] });
                    desk.client
                        .tell("worktrees:forceDeletePreservedBranch", request);
                }
            });
    }

    /// Shows in the middle how far it is.
    fn watch_making(&mut self, id: &str) {
        self.mode = Mode::Workspace;
        if let Some(before) = self.workspace.take() {
            self.makings.before = Some(before);
        }
        self.makings.watched = Some(id.to_owned());
        // A project that was just added does not take the user away from here.
        self.expected = None;
    }

    fn leave_making(&mut self, id: &str) {
        if self.makings.watched.as_deref() != Some(id) {
            return;
        }
        self.makings.leave();
        let before = self.makings.before.take();
        if let Some(before) = before.filter(|it| self.space(it).is_some()) {
            self.enter_workspace(&before);
        }
    }

    /// Stops it, or puts away what did not work.
    fn give_up_making(&mut self, id: &str) {
        self.leave_making(id);
        let on_its_way = |it: &&mut Making| it.is_on_its_way();
        match self.makings.get(id).filter(on_its_way) {
            Some(making) => making.given_up = true,
            None => self.makings.all.retain(|it| it.id != id),
        }
    }

    /// Back to the form, with all that was written.
    fn rewrite_making(&mut self, id: &str) {
        let Some(at) = self.makings.all.iter().position(|it| it.id == id) else {
            return;
        };
        self.leave_making(id);
        self.uncover();
        let mut making = self.makings.all.remove(at);
        making.draft.error = making.error;
        self.draft = Some(making.draft);
    }

    /// Issue/PR duplicate tracking is unavailable without GitHub integration.
    pub(super) fn is_being_made(&mut self, _draft: &Draft) -> bool {
        false
    }

    // ---- what it looks like ----

    fn name_of_making(&self, making: &Making) -> String {
        let name = making.draft.shown_name();
        let nameless = self.say("新工作区", "New Workspace");
        name.unwrap_or(nameless).to_owned()
    }

    /// Those of a project or a group, or all of them.
    pub(in crate::desk) fn makings_of(&self, project: Option<&str>, wanted: &str) -> Vec<String> {
        let all = self.makings.all.iter().filter(|it| {
            let fits = project.is_none_or(|own| it.draft.project == own);
            fits && !it.given_up && self.name_of_making(it).to_lowercase().contains(wanted)
        });
        all.map(|it| it.id.clone()).collect()
    }

    fn how_far(&self, making: &Making) -> &'static str {
        if making.asks {
            self.say("要不要运行安装脚本？", "Run the setup script?")
        } else if making.error.is_some() {
            self.say("没有建成", "Not made")
        } else {
            self.say("正在新建…", "Making it…")
        }
    }

    /// What git means, for whoever does not know its words.
    fn what_git_means(&self, error: &str) -> Option<&'static str> {
        let all = [
            (
                "is not a name a branch can have",
                self.say("分支不能叫这个名字", "a branch cannot be called that"),
            ),
            (
                "invalid reference",
                self.say(
                    "找不到要从那里开始的分支、标签或提交",
                    "there is no such branch, tag or commit to start at",
                ),
            ),
            (
                "is already used by worktree",
                self.say(
                    "别的工作区正在用这个分支",
                    "another workspace has the branch already",
                ),
            ),
            (
                "No space left on device",
                self.say("磁盘满了", "the disk is full"),
            ),
        ];
        all.into_iter()
            .find(|it| error.contains(it.0))
            .map(|it| it.1)
    }

    pub(in crate::desk) fn making_line(&self, id: &str, depth: usize) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let Some(making) = self.makings.all.iter().find(|it| it.id == id) else {
            return row([]);
        };
        let name = self.name_of_making(making);
        let sign = if making.is_on_its_way() {
            spinner(12.0)
        } else {
            icon("exclamationmark.triangle", 12.0, theme.warning)
        };
        let is_watched =
            self.mode == Mode::Workspace && self.makings.watched.as_deref() == Some(id);
        let (own, other) = (id.to_owned(), id.to_owned());
        let hint = if making.is_on_its_way() {
            self.say("不建了", "Do Not Make It")
        } else {
            self.say("收起", "Dismiss")
        };
        let stop = on(move |desk: &mut Self| desk.give_up_making(&other));
        let line = row([
            row([sign]).width(14.0),
            column([
                words(&name, 13.0, theme.foreground).height(18.0),
                words(self.how_far(making), 11.0, quiet).height(16.0),
            ])
            .grow(),
            symbol(theme, "xmark", hint, stop).size(20.0, 20.0),
        ])
        .name(format!("making {name}"))
        .gap(6.0)
        .height(46.0)
        .pad(0.0, 6.0, 0.0, 14.0 + depth as f64 * STEP)
        .radius(8.0)
        .hover(theme.sidebar_accent)
        .on_click(on(move |desk| desk.watch_making(&own)));
        let line = line.background_if(is_watched, theme.sidebar_accent);
        column([line]).pad(1.0, 8.0, 1.0, 8.0)
    }

    pub(in crate::desk) fn making_panel(&self) -> Option<Element> {
        let id = self.makings.watched.as_ref()?;
        let making = self.makings.all.iter().find(|it| it.id == *id)?;
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let name = words(self.name_of_making(making), 18.0, theme.foreground).semibold();
        let mut parts = vec![name];
        let does = |title: &str, kind: Kind, act: fn(&mut Self, &str)| {
            let own = id.clone();
            button(theme, title, kind, on(move |desk| act(desk, &own)))
        };
        let far = self.how_far(making);
        let buttons = if making.asks {
            parts.push(words(far, 13.0, theme.foreground));
            vec![
                does(
                    self.say("不运行", "Skip"),
                    Kind::Secondary,
                    |desk, id| desk.decide_making(id, false),
                ),
                does(self.say("运行", "Run"), Kind::Primary, |desk, id| {
                    desk.decide_making(id, true);
                }),
            ]
        } else if let Some(error) = &making.error {
            let why = self.what_git_means(error);
            let said = why.map_or_else(
                || far.to_owned(),
                |why| {
                    let between = if self.chinese { "：" } else { ": " };
                    format!("{far}{between}{why}")
                },
            );
            let head = row([
                icon("exclamationmark.triangle", 14.0, theme.warning),
                words(said, 13.0, theme.foreground).medium(),
            ]);
            parts.push(head.gap(7.0));
            let said = column([words(error, 12.5, quiet).lines(14)]);
            parts.push(said.max_width(560.0).pad(0.0, 24.0, 4.0, 24.0));
            vec![
                does(
                    self.say("收起", "Dismiss"),
                    Kind::Quiet,
                    Self::give_up_making,
                ),
                does(
                    self.say("改一改…", "Change…"),
                    Kind::Secondary,
                    Self::rewrite_making,
                ),
                does(
                    self.say("重试", "Try Again"),
                    Kind::Primary,
                    Self::send_making,
                ),
            ]
        } else {
            let taken = making.since.elapsed().as_millis() as u64;
            let mut line = vec![spinner(13.0), words(far, 13.0, quiet)];
            // Most are there before anybody could read this.
            if taken >= 1000 {
                line.push(words(duration(self.chinese, taken), 13.0, quiet));
            }
            parts.push(row(line).gap(7.0));
            vec![does(
                self.say("不建了", "Do Not Make It"),
                Kind::Secondary,
                Self::give_up_making,
            )]
        };
        parts.push(row(buttons).gap(8.0));
        let shown = column(parts)
            .gap(10.0)
            .align(Align::Center)
            .justify(Align::Center)
            .background(theme.background);
        Some(shown.name("workspace on its way"))
    }

    fn decide_making(&mut self, id: &str, runs: bool) {
        if let Some(making) = self.makings.get(id) {
            making.draft.runs_setup = Some(runs);
        }
        self.send_making(id);
    }
}
