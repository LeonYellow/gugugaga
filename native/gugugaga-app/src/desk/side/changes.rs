//! What the user does with changes: committing them, exchanging them with others, and getting out of
//! whatever git is in the middle of.

use gugugaga_kit::list::Place;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use super::changes_page::change_key;
use super::history::History;
use super::{Area, Change, Page, Repo};
use crate::desk::agents::Start;
use crate::desk::compare::Source;
use crate::desk::home::Home;
use crate::desk::parts::*;
use crate::desk::picks::Picks;
use crate::desk::refs::{Ref, Sort};
use crate::desk::Desk;

/// What did not work, and what git said about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Trouble {
    pub what: Failed,
    pub said: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    Commit,
    Push,
    Other,
}

/// What a branch has that the one it is compared with does not.
#[derive(Clone, Debug, Default)]
pub struct Compared {
    pub base: String,
    pub changes: Rc<Vec<Change>>,
    pub refused: bool,
}

/// What the user is doing in a repository.
#[derive(Default)]
pub struct Work {
    pub message: String,
    /// Rises whenever the text is put there by somebody else.
    pub put: u64,
    /// An agent is writing it.
    pub writes: bool,
    /// What git is asked to do right now.
    pub busy: Option<&'static str>,
    pub trouble: Option<Trouble>,
    pub folded: HashSet<&'static str>,
    /// Folders of which nothing is shown, each after the part of the page it is in.
    pub folders: HashSet<String>,
    /// Only files with this in their paths are listed, once somebody looks for some.
    pub filter: Option<String>,
    /// Changes that were picked to do something with all of them.
    pub picks: Picks,
    /// The branch to compare with, once it was asked for.
    pub base: Option<String>,
    base_asked: bool,
    pub compared: Option<Compared>,
    /// The branches of this repository, those with the newest commits first.
    pub branches: Vec<String>,
    /// How far the local base branch is behind the one it follows.
    old_base: Value,
    pub history: History,
    pub chosen: Option<String>,
    pub place: Rc<RefCell<Option<Place>>>,
}

/// The one thing to do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Some changes are staged, and those are committed.
    Commit,
    /// None are, so all are meant.
    CommitAll,
    Conclude,
    Publish,
    Push,
    Pull,
    Sync,
    Nothing,
}

impl Next {
    pub fn of(repo: &Repo) -> Self {
        let has = |area: Area| repo.in_area(area).next().is_some();
        if repo.conflicts().next().is_some() {
            return Self::Nothing;
        }
        if has(Area::Staged) {
            return Self::Commit;
        }
        if has(Area::Unstaged) || has(Area::Untracked) {
            return Self::CommitAll;
        }
        if repo.operation.is_some() {
            return Self::Conclude;
        }
        match (&repo.upstream, repo.ahead > 0, repo.behind > 0) {
            _ if repo.branch.is_none() || repo.head.is_none() => Self::Nothing,
            (None, ..) => Self::Publish,
            (_, true, true) => Self::Sync,
            (_, true, false) => Self::Push,
            (_, false, true) => Self::Pull,
            _ => Self::Nothing,
        }
    }
}

impl Desk {
    pub(super) fn work_mut(&mut self, home: &Home) -> &mut Work {
        self.side.work.entry(home.folder.clone()).or_default()
    }

    /// Looks up what the page of changes needs besides the changes.
    pub(super) fn follow_changes(&mut self, home: &Home) {
        let work = self.side.work.entry(home.folder.clone()).or_default();
        if !std::mem::replace(&mut work.base_asked, true) {
            let own = home.clone();
            let request = json!({ "repoId": home.project });
            self.client.ask(
                "repos:getBaseRefDefault",
                vec![request],
                move |desk, found| {
                    let found = found.unwrap_or_default();
                    let usual = found["defaultBaseRef"].as_str().map(ToOwned::to_owned);
                    let space = desk.space(&own.workspace);
                    let pinned = space.and_then(|it| it.base.clone());
                    desk.work_mut(&own).base = pinned.or(usual);
                    desk.compare_branch(&own);
                },
            );
            self.read_history(home, false);
            self.read_branches(home);
        }
    }

    fn read_branches(&mut self, home: &Home) {
        let (own, request) = (home.clone(), home.of_git(json!({})));
        let what = format!("branches of {}", home.folder);
        self.call_anew(what, "git.localBranches", request, move |desk, found| {
            let found = found.unwrap_or_default();
            let all = found["branches"].as_array().into_iter().flatten();
            let all = all.filter_map(|it| it["name"].as_str());
            desk.work_mut(&own).branches = all.map(Into::into).collect();
        });
        let (own, request) = (home.clone(), home.of_git(json!({})));
        let status = "git.localBaseBranchSyncStatus";
        let what = format!("old base of {}", home.folder);
        self.call_anew(what, status, request, move |desk, found| {
            desk.work_mut(&own).old_base = found.unwrap_or_default();
        });
    }

    /// Brings the local base branch up to the remote one, which can be taken back.
    fn update_base(&mut self, home: &Home) {
        let busy = self.say("正在更新", "Updating");
        let work = self.work_mut(home);
        if work.busy.is_some() {
            return;
        }
        (work.busy, work.trouble) = (Some(busy), None);
        let about = work.old_base.clone();
        let (own, request) = (home.clone(), home.of_git(about.clone()));
        let sync = "git.syncLocalBaseBranch";
        self.client.call(sync, request, move |desk, done| {
            desk.work_mut(&own).busy = None;
            desk.look_at_repo_now(&own);
            desk.read_branches(&own);
            let done = match done {
                Ok(done) => done,
                Err(said) => {
                    let what = Failed::Other;
                    desk.work_mut(&own).trouble = Some(Trouble { what, said });
                    return;
                }
            };
            let branch = about["localBranch"].as_str().unwrap_or("main").to_owned();
            let said = if desk.chinese {
                format!("本地的 {branch} 跟上了远程")
            } else {
                format!("The local {branch} is up to date")
            };
            let request = json!({ "localBranch": branch, "previousOid": done["previousOid"] });
            let request = own.of_git(request);
            let undo = on(move |desk: &mut Self| {
                let undo = "git.undoLocalBaseBranchSync";
                desk.client.call(undo, request.clone(), |desk, done| {
                    if let Err(error) = done {
                        desk.complain(error);
                    }
                });
            });
            desk.tell(said, Some((desk.say("撤销", "Undo").into(), undo)));
        });
    }

    /// Checks out a branch, or a commit without being on any.
    pub(super) fn switch_to(&mut self, home: &Home, branch: &str, detached: bool) {
        self.switch_with(home, json!({ "branch": branch, "detached": detached }));
    }

    fn switch_with(&mut self, home: &Home, request: Value) {
        let busy = self.say("正在切换", "Switching");
        let work = self.work_mut(home);
        if work.busy.is_some() {
            return;
        }
        (work.busy, work.trouble) = (Some(busy), None);
        let (own, request) = (home.clone(), home.of_git(request));
        self.client
            .call("git.switchBranch", request, move |desk, done| {
                let what = Failed::Other;
                let trouble = done.err().map(|said| Trouble { what, said });
                if let Some(trouble) = &trouble {
                    // Whoever is in the graph does not see the panel's own card.
                    desk.warn(trouble.said.clone(), None);
                }
                let work = desk.work_mut(&own);
                (work.busy, work.trouble) = (None, trouble);
                desk.look_at_repo_now(&own);
                desk.load_spaces(&own.project);
            });
    }

    /// The same for a branch as it was chosen, wherever it is.
    pub(in crate::desk) fn switch_to_ref(&mut self, home: &Home, name: &Ref) {
        let spaces = self.spaces.get(&home.project).into_iter().flatten();
        let mut spaces = spaces.filter(|it| it.branch == name.local() && it.path != home.folder);
        if let Some(space) = spaces.next().map(|it| it.id.clone()) {
            // Git checks a branch out only once.
            return self.go_to(&space);
        }
        let work = self.side.work.get(&home.folder);
        let is_here = work.is_some_and(|it| it.branches.iter().any(|it| it == name.local()));
        match name.sort {
            Sort::Remote if !is_here => self.switch_with(
                home,
                json!({
                    "branch": name.name, "track": true,
                }),
            ),
            _ => self.switch_to(home, name.local(), false),
        }
    }

    /// Something was committed, fetched or checked out.
    pub(super) fn changes_moved(&mut self, home: &Home) {
        if self.side.work.contains_key(&home.folder) {
            self.read_branches(home);
            self.compare_branch(home);
            self.read_history(home, false);
        }
        self.compare_again(home);
    }

    fn compare_branch(&mut self, home: &Home) {
        let branch = self.repo(home).and_then(|it| it.branch.clone());
        let work = self.work_mut(home);
        let base = work.base.clone().filter(|it| {
            // Nothing is ever ahead of itself.
            branch.as_ref() != Some(it) && !it.is_empty()
        });
        let Some(base) = base else {
            work.compared = None;
            return;
        };
        let (own, request) = (home.clone(), json!({ "baseRef": base }));
        self.ask_anew(
            format!("changes of the branch in {}", home.folder),
            "git:branchCompare",
            home.of_git(request),
            move |desk, found| {
                let found = found.unwrap_or_default();
                let summary = &found["summary"];
                let entries = found["entries"].as_array().into_iter().flatten();
                let mut changes: Vec<Change> = entries.filter_map(Change::read).collect();
                changes.sort_by_cached_key(|it| it.path.to_lowercase());
                desk.work_mut(&own).compared = Some(Compared {
                    base,
                    changes: Rc::new(changes),
                    refused: summary["status"] != "ready",
                });
            },
        );
    }

    /// Lets git do something that takes a moment, and tells what went wrong.
    pub(super) fn run_git(
        &mut self,
        home: &Home,
        (busy, failed): (&'static str, Failed),
        channel: &str,
        request: Value,
        then: impl FnOnce(&mut Self) + Send + 'static,
    ) {
        let work = self.work_mut(home);
        if work.busy.is_some() {
            return;
        }
        (work.busy, work.trouble) = (Some(busy), None);
        let own = home.clone();
        self.client
            .ask(channel, vec![home.of_git(request)], move |desk, done| {
                desk.work_mut(&own).busy = None;
                let said = match &done {
                    Err(error) => Some(error.clone()),
                    // Some say it in their answer.
                    Ok(answer) if answer["success"] == false => {
                        Some(answer["error"].as_str().unwrap_or("?").to_owned())
                    }
                    Ok(answer) => {
                        let refused = ["refused", "failed"];
                        let outcome = answer["outcome"].as_str().unwrap_or_default();
                        let said = answer["message"].as_str().unwrap_or("?");
                        refused.contains(&outcome).then(|| said.to_owned())
                    }
                };
                desk.look_at_repo_now(&own);
                match said {
                    Some(said) => {
                        let what = failed;
                        desk.work_mut(&own).trouble = Some(Trouble { what, said });
                    }
                    None => then(desk),
                }
            });
    }

    // ---- committing ----

    pub(super) fn commit(&mut self, home: &Home, then_push: bool) {
        let Some(repo) = self.repo(home) else { return };
        let all = match Next::of(repo) {
            Next::Commit => Vec::new(),
            Next::CommitAll => repo.changes.to_vec(),
            Next::Conclude => return self.conclude(home),
            _ => return,
        };
        let message = self.work_mut(home).message.trim().to_owned();
        if message.is_empty() {
            let said = self.say("先写提交说明", "Write a commit message first");
            return self.complain(said);
        }
        let own = home.clone();
        let commit = move |desk: &mut Self| {
            let busy = (desk.say("正在提交", "Committing"), Failed::Commit);
            let home = own.clone();
            desk.run_git(
                &own,
                busy,
                "git:commit",
                json!({ "message": message }),
                move |desk| {
                    let work = desk.work_mut(&home);
                    work.message.clear();
                    work.put += 1;
                    if then_push {
                        desk.push(&home, false);
                    }
                },
            );
        };
        if all.is_empty() {
            return commit(self);
        }
        let paths: Vec<&str> = all.iter().map(|it| it.path.as_str()).collect();
        let busy = (self.say("正在暂存", "Staging"), Failed::Other);
        let request = json!({ "filePaths": paths });
        self.run_git(home, busy, "git:bulkStage", request, commit);
    }

    /// Return in the message, with Command held.
    pub(in crate::desk) fn commit_by_key(&mut self) {
        if let Some(home) = self.effective_home().and_then(|it| self.repo_home(&it)) {
            self.commit(&home, false);
        }
    }

    /// Lets an agent write the message.
    pub(super) fn write_message(&mut self, home: &Home) {
        let own = home.clone();
        let work = self.work_mut(home);
        if std::mem::replace(&mut work.writes, true) {
            // Asked again, it stops.
            work.writes = false;
            let request = home.of_git(json!({}));
            return self.client.tell("git:cancelGenerateCommitMessage", request);
        }
        work.trouble = None;
        let request = home.of_git(json!({ "whenNothingIsStaged": "all" }));
        self.client.ask(
            "git:generateCommitMessage",
            vec![request],
            move |desk, made| {
                let work = desk.work_mut(&own);
                if !std::mem::take(&mut work.writes) {
                    return;
                }
                let made = made.unwrap_or_else(|error| json!({ "error": error }));
                match made["message"].as_str() {
                    Some(message) => {
                        work.message = message.to_owned();
                        work.put += 1;
                    }
                    None if made["canceled"] == true || made["errorCode"] == "canceled" => {}
                    None => {
                        let said = made["error"].as_str().unwrap_or("?").to_owned();
                        desk.complain(said);
                    }
                }
            },
        );
    }

    // ---- others ----

    pub(super) fn push(&mut self, home: &Home, force: bool) {
        let busy = (self.say("正在推送", "Pushing"), Failed::Push);
        let request = json!({ "forceWithLease": force });
        self.run_git(home, busy, "git:push", request, |_| {});
    }

    pub(super) fn pull(&mut self, home: &Home, then_push: bool) {
        let busy = (self.say("正在拉取", "Pulling"), Failed::Other);
        let own = home.clone();
        self.run_git(home, busy, "git:pull", json!({}), move |desk| {
            if then_push {
                desk.push(&own, false);
            }
        });
    }

    fn fetch(&mut self, home: &Home) {
        let busy = (self.say("正在获取", "Fetching"), Failed::Other);
        let own = home.clone();
        self.run_git(home, busy, "git:fetch", json!({}), move |desk| {
            desk.changes_moved(&own);
        });
    }

    pub(super) fn do_next(&mut self, home: &Home) {
        let Some(next) = self.repo(home).map(Next::of) else {
            return;
        };
        match next {
            Next::Commit | Next::CommitAll => self.commit(home, false),
            Next::Conclude => self.conclude(home),
            Next::Publish | Next::Push => self.push(home, false),
            Next::Pull => self.pull(home, false),
            Next::Sync => self.pull(home, true),
            Next::Nothing => {}
        }
    }

    fn force_push(&mut self, home: &Home) {
        let own = home.clone();
        let mut dialog = Dialog::new(
            self.say("强制推送？", "Force push?"),
            self.say("强制推送", "Force Push"),
            move |desk, _| {
                desk.close_dialog();
                desk.push(&own, true);
            },
        );
        dialog.detail = self
            .say(
                "远程分支会改成和本地一样。别人在这期间推送过的话，会自动中止。",
                "The remote branch becomes what yours is. This stops if somebody else has pushed since.",
            )
            .into();
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    // ---- what git is in the middle of ----

    /// Goes on, once every conflict is settled.
    pub(in crate::desk) fn conclude(&mut self, home: &Home) {
        let operation = self.repo(home).and_then(|it| it.operation.clone());
        let busy = (self.say("正在继续", "Continuing"), Failed::Commit);
        let (channel, request) = match operation.as_deref() {
            Some("merge") => ("git:completeMerge", json!({})),
            Some("rebase") => ("git:continueRebase", json!({})),
            Some(other) => ("git:sequencerContinue", json!({ "operation": other })),
            None => return,
        };
        self.run_git(home, busy, channel, request, |_| {});
    }

    pub(super) fn give_up(&mut self, home: &Home) {
        let operation = self.repo(home).and_then(|it| it.operation.clone());
        let Some(operation) = operation else { return };
        let own = home.clone();
        let mut dialog = Dialog::new(
            self.say("放弃这次操作？", "Abort this?"),
            self.say("放弃", "Abort"),
            move |desk, _| {
                desk.close_dialog();
                let (channel, request) = match operation.as_str() {
                    "merge" => ("git:abortMerge", json!({})),
                    "rebase" => ("git:abortRebase", json!({})),
                    other => ("git:sequencerAbort", json!({ "operation": other })),
                };
                let busy = (desk.say("正在放弃", "Aborting"), Failed::Other);
                desk.run_git(&own, busy, channel, request, |_| {});
            },
        );
        dialog.detail = self
            .say(
                "一切回到开始之前，已经解决的冲突也会丢掉。",
                "Everything goes back to how it was before, and conflicts that were settled are lost.",
            )
            .into();
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    /// Settles a conflict with what one side has.
    pub(super) fn settle(&mut self, home: &Home, path: &str, side: &str) {
        let request = json!({ "filePath": path, "resolution": side });
        self.ask_git(home, "git:resolveConflict", request);
    }

    // ---- branches ----

    pub(super) fn new_branch(&mut self, home: &Home, from: Option<(String, String)>) {
        let own = home.clone();
        let start = from.as_ref().map(|it| it.0.clone());
        let mut dialog = Dialog::new(
            self.say("新建分支", "New branch"),
            self.say("新建", "Create"),
            move |desk, name| {
                let name = name.trim().replace(' ', "-");
                let start = start.clone().unwrap_or_else(|| "HEAD".into());
                let request = json!({ "name": name, "startPoint": start });
                let home = own.clone();
                desk.client.ask(
                    "git:createBranch",
                    vec![own.of_git(request)],
                    move |desk, made| {
                        let made = made.unwrap_or_else(|error| json!({ "message": error }));
                        if made["outcome"] == "landed" {
                            desk.close_dialog();
                            desk.look_at_repo_now(&home);
                            desk.load_spaces(&home.project);
                        } else {
                            let said = made["message"].as_str().unwrap_or("?").to_owned();
                            desk.dialog_failed(said);
                        }
                    },
                );
            },
        );
        dialog.detail = match &from {
            Some((_, name)) if self.chinese => format!("从 {name} 开始，建好后切换过去。"),
            Some((_, name)) => format!("It begins at {name}, and is checked out."),
            None => self
                .say(
                    "从现在的位置开始，建好后切换过去。",
                    "It begins here, and is checked out.",
                )
                .into(),
        };
        dialog.required = true;
        dialog.field = Some((self.say("分支名", "Name").into(), String::new()));
        self.open_dialog(dialog);
    }

    fn choose_base(&mut self, home: &Home) {
        let own = home.clone();
        let hint = self.say("和哪个分支比较", "Compare with which branch");
        self.choose_ref(
            home,
            hint,
            |_| true,
            move |desk, name| {
                desk.compare_with(&own, &name.name);
            },
        );
    }

    /// Compares the branch with another one from now on.
    fn compare_with(&mut self, home: &Home, name: &str) {
        self.update_space(&home.workspace, json!({ "baseRef": name }));
        self.work_mut(home).base = Some(name.to_owned());
        self.compare_branch(home);
    }

    pub(in crate::desk) fn choose_branch(&mut self, home: &Home) {
        let own = home.clone();
        let hint = self.say("切换到哪个分支", "Switch to which branch");
        self.choose_ref(
            home,
            hint,
            |it| it.sort != Sort::Tag,
            move |desk, name| {
                desk.switch_to_ref(&own, name);
            },
        );
    }

    fn rebase(&mut self, home: &Home) {
        let Some(base) = self.work_mut(home).base.clone() else {
            return;
        };
        let busy = (self.say("正在变基", "Rebasing"), Failed::Other);
        // What is not committed is put aside meanwhile, and comes back afterwards.
        let is_dirty = self.repo(home).is_some_and(|it| !it.changes.is_empty());
        let request = json!({ "baseRef": base, "autostash": is_dirty });
        self.run_git(home, busy, "git:rebaseFromBase", request, |_| {});
    }

    fn branch_choices(&self, home: &Home, current: Option<&str>, is_free: bool) -> Vec<Item> {
        const MOST: usize = 12;
        let work = self.side.work.get(&home.folder);
        let all = work.into_iter().flat_map(|it| &it.branches).take(MOST);
        let all = all.map(|name| {
            let own = home.clone();
            let is_here = current == Some(name.as_str());
            let branch = Ref {
                id: format!("refs/heads/{name}"),
                name: name.clone(),
                sort: Sort::Branch,
            };
            item(name, move |desk| desk.switch_to_ref(&own, &branch))
                .checked(is_here)
                .enabled(is_free && !is_here)
                .into()
        });
        let own = home.clone();
        let title = self.say("查找分支…", "Find a Branch…");
        let find = item(title, move |desk| desk.choose_branch(&own));
        let find = find.symbol("magnifyingglass").enabled(is_free);
        all.chain([Item::Line, find.into()]).collect()
    }

    pub(super) fn branch_menu(&self, home: &Home) -> Vec<Item> {
        let Some(repo) = self.repo(home) else {
            return Vec::new();
        };
        let work = self.side.work.get(&home.folder);
        let act = |zh, en, sign: &str, act: fn(&mut Self, &Home)| {
            let own = home.clone();
            item(self.say(zh, en), move |desk| act(desk, &own)).symbol(sign)
        };
        let is_free = work.is_none_or(|it| it.busy.is_none());
        let has_upstream = repo.upstream.is_some();
        let mut items: Vec<Item> = vec![
            act("获取", "Fetch", "arrow.clockwise", Self::fetch)
                .enabled(is_free)
                .into(),
            act("拉取", "Pull", "arrow.down", |desk, home| {
                desk.pull(home, false);
            })
            .enabled(is_free && has_upstream)
            .into(),
            act(
                "只快进地拉取",
                "Pull, Fast-Forward Only",
                "forward.end",
                |desk, home| {
                    let busy = (desk.say("正在拉取", "Pulling"), Failed::Other);
                    desk.run_git(home, busy, "git:fastForward", json!({}), |_| {});
                },
            )
            .enabled(is_free && repo.behind > 0)
            .into(),
            act("推送", "Push", "arrow.up", |desk, home| {
                desk.push(home, false);
            })
            .enabled(is_free && repo.head.is_some())
            .into(),
            act(
                "强制推送…",
                "Force Push…",
                "exclamationmark.arrow.up",
                Self::force_push,
            )
            .enabled(is_free && has_upstream)
            .into(),
            Item::Line,
            Item::Group {
                title: self.say("切换分支", "Switch Branch").into(),
                items: self.branch_choices(home, repo.branch.as_deref(), is_free),
            },
            act(
                "新建分支…",
                "New Branch…",
                "arrow.triangle.branch",
                |desk, home| {
                    desk.new_branch(home, None);
                },
            )
            .into(),
        ];
        if let Some(base) = work.and_then(|it| it.base.clone()) {
            let title = if self.chinese {
                format!("变基到最新的 {base}")
            } else {
                format!("Rebase onto {base}")
            };
            let own = home.clone();
            items.push(
                item(title, move |desk| desk.rebase(&own))
                    .enabled(is_free && repo.operation.is_none())
                    .into(),
            );
        }
        items.push(
            act(
                "更改比较的分支…",
                "Compare with Another Branch…",
                "arrow.left.arrow.right",
                Self::choose_base,
            )
            .into(),
        );
        let base = work.and_then(|it| it.base.as_ref());
        if let Some(upstream) = repo.upstream.clone().filter(|it| Some(it) != base) {
            let (title, own) = (
                if self.chinese {
                    format!("和 {upstream} 比较")
                } else {
                    format!("Compare with {upstream}")
                },
                home.clone(),
            );
            items.push(item(title, move |desk| desk.compare_with(&own, &upstream)).into());
        }
        items.push(
            act(
                "Git 图谱",
                "Git Graph",
                "point.3.connected.trianglepath.dotted",
                |desk, home| desk.open_graph(home),
            )
            .into(),
        );
        if let Some(old) = work.map(|it| &it.old_base) {
            if old["canFastForward"] == true {
                let (branch, count) = (old["localBranch"].as_str(), old["behind"].as_u64());
                let (branch, count) = (branch.unwrap_or("main"), count.unwrap_or(0));
                let title = if self.chinese {
                    format!("更新本地的 {branch}（落后 {count} 个提交）")
                } else {
                    format!("Update Local {branch} ({count} Commits Behind)")
                };
                let own = home.clone();
                let update = item(title, move |desk| desk.update_base(&own));
                items.push(update.enabled(is_free).into());
            }
        }
        if let Some(branch) = repo.branch.clone() {
            items.push(Item::Line);
            items.push(
                item(self.say("复制分支名", "Copy Branch Name"), move |_| {
                    gugugaga_kit::clipboard::write(&branch);
                })
                .symbol("doc.on.doc")
                .into(),
            );
        }
        items.push(Item::Line);
        let grouped = self.settings["sourceControlViewMode"] == "tree";
        items.push(
            item(
                self.say("按文件夹分组", "Group by Folder"),
                move |desk| {
                    let mode = if grouped { "list" } else { "tree" };
                    desk.change_settings(json!({ "sourceControlViewMode": mode }));
                },
            )
            .checked(grouped)
            .into(),
        );
        items
    }

    // ---- agents ----

    /// What the user wants agents to be told besides, for a kind of task.
    pub(in crate::desk) fn task(&self, kind: &str, prompt: String) -> String {
        let template = &self.settings["sourceControlAi"]["actions"][kind]["commandInputTemplate"];
        match template.as_str().filter(|it| it.contains("{basePrompt}")) {
            Some(template) => template.replace("{basePrompt}", &prompt),
            None => prompt,
        }
    }

    pub(in crate::desk) fn settle_with_agent(&mut self, home: &Home) {
        let Some(repo) = self.repo(home) else { return };
        let operation = repo.operation.clone().unwrap_or_else(|| "merge".into());
        let files: Vec<String> = repo
            .conflicts()
            .map(|it| format!("- {}", it.path))
            .collect();
        let prompt = conflict_prompt(self.chinese, &operation, &files.join("\n"));
        let prompt = self.task("resolveConflicts", prompt);
        self.give_task(&prompt, None);
    }

    pub(super) fn fix_with_agent(&mut self, home: &Home) {
        let trouble = self.work_mut(home).trouble.take();
        let Some(trouble) = trouble else { return };
        let (kind, what) = match trouble.what {
            Failed::Commit => ("fixCommitFailure", "git commit"),
            Failed::Push => ("fixPushFailure", "git push"),
            Failed::Other => ("fixPushFailure", "git"),
        };
        let prompt = failure_prompt(self.chinese, what, &trouble.said);
        let prompt = self.task(kind, prompt);
        self.give_task(&prompt, None);
    }

    /// Gives a task to an agent: to the one the user works with, or to a new one.
    pub(in crate::desk) fn give_task(&mut self, prompt: &str, agent: Option<&str>) {
        if agent.is_none() && self.takes_paths() {
            return self.hand_over_words(prompt);
        }
        let agent = agent
            .map(ToOwned::to_owned)
            .or_else(|| self.default_agent());
        match agent {
            Some(agent) => {
                let start = Start {
                    prompt,
                    ..Start::default()
                };
                self.open_agent(&agent, start);
            }
            None => self.start_default_agent(),
        }
    }

    // ---- looking at them ----

    pub(super) fn look_at_change(&mut self, home: &Home, change: &Change, stays: bool) {
        let source = Source::Open {
            area: Some(change.area),
            path: Some(change.path.clone()),
        };
        if let Some(work) = self.side.work.get_mut(&home.folder) {
            work.chosen = Some(change_key(change));
        }
        if change.conflict.is_some() {
            return self.open_clashes(home, Some(&change.path));
        }
        self.open_comparison(home, &source, stays);
    }

    pub(super) fn look_at_all(&mut self, home: &Home) {
        let source = Source::Open {
            area: None,
            path: None,
        };
        self.open_comparison(home, &source, true);
    }

    pub(in crate::desk) fn look_at_all_changes(&mut self) {
        if let Some(home) = self.effective_home().and_then(|it| self.repo_home(&it)) {
            self.show_side_page(Page::Changes);
            self.look_at_all(&home);
        }
    }
}

fn conflict_prompt(chinese: bool, operation: &str, files: &str) -> String {
    if chinese {
        format!(
            "解决这个工作区里 git {operation} 的冲突，并完成这次操作。\n\n有冲突的文件：\n{files}\n\n\
             - 先用 git status 确认现状；如果还有别的 git 命令在这里运行，停下来告诉我。\n\
             - 每处冲突都看清两边的意图和附近的代码，两边的改动都要保留，不能只挑一边了事。\n\
             - 解决后暂存这些文件，运行 git diff --check，再继续这次操作。\n\
             - 不要动无关的改动，不要用 git reset --hard、git checkout . 或放弃这次操作，也不要推送。\n\
             - 拿不准该保留哪边时先问我。"
        )
    } else {
        format!(
            "Resolve the conflicts of the current git {operation} in this workspace, and complete it.\n\n\
             Files with conflicts:\n{files}\n\n\
             - Look at git status first. If another git command is still running here, stop and tell me.\n\
             - Understand what both sides wanted, with the code around it, and keep both; do not just pick one side.\n\
             - Stage the files once they are resolved, run git diff --check, and continue the {operation}.\n\
             - Leave unrelated changes alone. Do not use git reset --hard or git checkout ., do not abort, and do not push.\n\
             - Ask me when it is not clear which side is right."
        )
    }
}

fn failure_prompt(chinese: bool, what: &str, said: &str) -> String {
    let said = said.trim();
    if chinese {
        format!(
            "{what} 失败了，找出原因并修好，让我能再试一次。\n\n输出：\n```\n{said}\n```\n\n\
             只做必要的修改，不要跳过钩子，不要替我提交或推送。"
        )
    } else {
        format!(
            "{what} has failed. Find out why and fix it, so that I can try again.\n\nOutput:\n```\n{said}\n```\n\n\
             Change only what is necessary, do not skip hooks, and do not commit or push for me."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_what_comes_next() {
        let next = |entries: Value, operation: &str, upstream: Value| {
            let mut repo = Repo::default();
            repo.read(&json!({
                "entries": entries, "conflictOperation": operation, "head": "a",
                "branch": "refs/heads/b", "upstreamStatus": upstream,
            }));
            Next::of(&repo)
        };
        let change = |area: &str| json!({ "path": "a", "status": "modified", "area": area });
        let conflict = json!({
            "path": "c", "status": "modified", "area": "unstaged",
            "conflictKind": "both_modified", "conflictStatus": "unresolved",
        });
        let counts = |ahead: u64, behind: u64| json!({ "hasUpstream": true, "upstreamName": "o/b", "ahead": ahead, "behind": behind });
        let none = || json!({ "hasUpstream": false });
        assert_eq!(
            next(
                json!([change("staged"), change("unstaged")]),
                "unknown",
                none()
            ),
            Next::Commit
        );
        assert_eq!(
            next(json!([change("untracked")]), "unknown", none()),
            Next::CommitAll
        );
        assert_eq!(
            next(json!([change("staged"), conflict]), "merge", none()),
            Next::Nothing
        );
        assert_eq!(next(json!([]), "merge", none()), Next::Conclude);
        assert_eq!(next(json!([]), "unknown", none()), Next::Publish);
        assert_eq!(next(json!([]), "unknown", counts(2, 0)), Next::Push);
        assert_eq!(next(json!([]), "unknown", counts(0, 1)), Next::Pull);
        assert_eq!(next(json!([]), "unknown", counts(2, 1)), Next::Sync);
        assert_eq!(next(json!([]), "unknown", counts(0, 0)), Next::Nothing);
    }
}
