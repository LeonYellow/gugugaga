//! Deleting workspaces, one or several of them, once the user knows what goes with them.

use serde_json::{json, Value};
use std::collections::VecDeque;

use super::model::Space;
use super::parts::*;
use super::Desk;

/// What git says when a workspace has repositories within it.
const SUBMODULES: &str = "containing submodules";
/// Why a workspace is not deleted, and what the user has to waive for it to be.
const WAIVERS: [(&str, &str); 3] = [
    ("Archive hook failed", "skipArchive"),
    ("contains modified or untracked files", "force"),
    (SUBMODULES, "force"),
];
/// How many files are named one by one.
const NAMED: usize = 6;

/// What would be gone with a workspace.
#[derive(Clone, Debug, Default, PartialEq)]
struct Loss {
    /// Files with changes in no commit.
    changes: Vec<String>,
    /// Files that git ignores and nobody else has.
    alone: Vec<String>,
    alone_count: usize,
    /// Repositories within it with commits that are nowhere else, and whether there are any at all.
    inner: Vec<String>,
    has_inner: bool,
    /// Other workspaces in its folder, the way the backend wants them approved.
    nested: Value,
    /// The script that came with it to run before it goes, if the user has not read that.
    last: Value,
}

impl Loss {
    /// `folder` is where the workspace is.
    fn read(folder: &str, status: &Value, alone: &Value, nested: Value) -> Self {
        let paths = |all: &Value, name: &str| -> Vec<String> {
            let all = all.as_array().into_iter().flatten();
            let path = |it: &Value| {
                let path = if name.is_empty() { it } else { &it[name] };
                path.as_str().map(ToOwned::to_owned)
            };
            all.filter_map(path).collect()
        };
        let mut changes = paths(&status["entries"], "path");
        // To git, another workspace in there is just a folder it does not know.
        let within = paths(&nested, "path");
        changes.retain(|it| {
            let whole = format!("{folder}/{}", it.trim_end_matches('/'));
            !within.contains(&whole)
        });
        // One that is staged and then changed again is listed twice.
        changes.sort();
        changes.dedup();
        Self {
            changes,
            alone: paths(&alone["samplePaths"], ""),
            alone_count: alone["count"].as_u64().unwrap_or(0) as usize,
            inner: paths(&alone["submodulesAtRisk"], ""),
            has_inner: !paths(&alone["submodules"], "").is_empty(),
            nested,
            last: Value::Null,
        }
    }

    fn nested_paths(&self) -> Vec<&str> {
        let all = self.nested.as_array().into_iter().flatten();
        all.filter_map(|it| it["path"].as_str()).collect()
    }

    fn told(&self, desk: &Desk) -> String {
        let list = |all: &[String], count: usize| {
            let mut shown: Vec<String> = all.iter().take(NAMED).cloned().collect();
            let rest = count.saturating_sub(shown.len());
            if rest > 0 {
                shown.push(if desk.chinese {
                    format!("还有 {rest} 个")
                } else {
                    format!("and {rest} more")
                });
            }
            shown.join("\n")
        };
        let mut told = String::new();
        let mut add = |title: &str, list: String| told += &format!("\n\n{title}\n{list}");
        if !self.changes.is_empty() {
            let title = desk.say(
                "这些改动还没有提交，会丢失：",
                "These changes are in no commit, and are lost:",
            );
            add(title, list(&self.changes, self.changes.len()));
        }
        if self.alone_count > 0 {
            let title = desk.say(
                "这些被 git 忽略的文件只有这里有，会丢失：",
                "Git ignores these files, and there are no others like them:",
            );
            add(title, list(&self.alone, self.alone_count));
        }
        if !self.inner.is_empty() {
            let title = desk.say(
                "子模块里还没推送的提交也会删掉，找不回来：",
                "Commits in its submodules that were not pushed are gone for good:",
            );
            add(title, list(&self.inner, self.inner.len()));
        }
        let nested = self.nested_paths();
        if !nested.is_empty() {
            let title = desk.say(
                "里面还有别的工作区，会一起删掉：",
                "There are other workspaces inside, which go with it:",
            );
            add(title, nested.join("\n"));
        }
        told
    }
}

/// Workspaces on their way out, one after the other.
#[derive(Default)]
struct Leaving {
    next: VecDeque<(Space, Value)>,
    /// Branches that git kept, each with its workspace.
    kept: Vec<(String, String)>,
    /// Those that stayed, and why.
    failed: Vec<(String, String)>,
    /// Several at once cannot be asked about one by one.
    several: bool,
}

impl Desk {
    /// Whether a workspace can be deleted. The project's own checkout cannot.
    pub(super) fn can_delete(&self, space: &Space) -> bool {
        let mut projects = self.projects.iter();
        let plain = projects.any(|it| it.id == space.project && it.folder);
        !space.main && !plain
    }

    /// Finds out what would be gone with some workspaces.
    fn weigh(&self, spaces: Vec<Space>, then: fn(&mut Self, Vec<(Space, Loss)>)) {
        let homes = spaces.iter().map(|it| self.home_of(&it.id));
        let homes: Vec<Option<Value>> = homes
            .map(|it| it.map(|home| home.of_git(json!({}))))
            .collect();
        self.aside(
            move |backend| {
                let weighed = spaces.into_iter().zip(homes).map(|(space, home)| {
                    let ask = |channel: &str, with: &Value| {
                        backend.request(channel, with.clone()).unwrap_or_default()
                    };
                    let of_git = |channel: &str| home.as_ref().map(|it| ask(channel, it));
                    let status = of_git("git:status").unwrap_or_default();
                    let alone = of_git("git:atRiskLocalFiles").unwrap_or_default();
                    let own = json!({ "worktreeId": space.id });
                    let nested = ask("worktrees:previewNestedRemoval", &own);
                    let mut loss = Loss::read(&space.path, &status, &alone, nested);
                    loss.last = ask("hooks:lastScript", &own);
                    (space, loss)
                });
                weighed.collect::<Vec<_>>()
            },
            then,
        );
    }

    /// Asks whether to delete a workspace, once it is known what else would go with it.
    pub(super) fn delete_space(&mut self, space: &Space) {
        if let Some(folder) = space.id.strip_prefix("folder:") {
            return self.delete_folder(space, folder.to_owned());
        }
        self.weigh(vec![space.clone()], |desk, mut weighed| {
            if let Some((space, loss)) = weighed.pop() {
                desk.ask_to_delete(&space, &loss, None, None);
            }
        });
    }

    fn request(space: &Space, loss: &Loss) -> Value {
        let mut request = json!({
            "worktreeId": space.id, "approvedNestedWorktrees": loss.nested,
        });
        // The user has seen what is lost, so nobody has to ask again.
        if !loss.changes.is_empty() || loss.has_inner {
            request["force"] = json!(true);
        }
        request
    }

    /// `refused` is why it did not work so far, and `again` the request that does it all the same.
    fn ask_to_delete(
        &mut self,
        space: &Space,
        loss: &Loss,
        again: Option<Value>,
        refused: Option<String>,
    ) {
        let script = refused
            .as_ref()
            .is_some_and(|it| it.contains("Archive hook"));
        let inner = refused.as_ref().is_some_and(|it| it.contains(SUBMODULES));
        let title = if script {
            self.say(
                "删除前的脚本失败了，仍然删除？",
                "Its last script failed. Delete it all the same?",
            )
        } else if inner {
            self.say(
                "连同里面的子模块一起删除？",
                "Delete it with its submodules?",
            )
        } else if refused.is_some() || !loss.changes.is_empty() {
            self.say("连同改动一起删除？", "Delete it with its changes?")
        } else {
            self.say("删除工作区？", "Delete this workspace?")
        };
        let request = again.unwrap_or_else(|| Self::request(space, loss));
        let go = |request: Value| {
            let own = space.clone();
            move |desk: &mut Self| {
                desk.close_dialog();
                desk.remove_all(Leaving {
                    next: [(own.clone(), request.clone())].into(),
                    ..Leaving::default()
                });
            }
        };
        let is_unread = loss.last.is_object();
        let action = if is_unread {
            self.say("不运行，直接删除", "Delete Without It")
        } else {
            self.say("删除", "Delete")
        };
        let delete = go(request.clone());
        let mut dialog = Dialog::new(title, action, move |desk, _| delete(desk));
        dialog.detail = format!("{}\n{}{}", space.name, space.path, loss.told(self));
        dialog.destructive = true;
        if is_unread {
            let about = self.say(
                "它自带一个删除前要跑的脚本，你还没看过：",
                "It came with a script to run before it is deleted, which you have not read:",
            );
            dialog.detail += &format!("\n\n{about}");
            dialog.script = loss.last["scriptContent"].as_str().map(Into::into);
            let hash = loss.last["contentHash"].clone();
            let mut request = request;
            request["approvedArchiveHash"] = hash.clone();
            let (project, run) = (space.project.clone(), go(request));
            let title = self.say("运行它，再删除", "Run It, Then Delete");
            let run = std::rc::Rc::new(move |desk: &mut Self| {
                desk.trust_script(&project, "archive", &hash);
                run(desk);
            });
            dialog.other = Some((title.into(), run));
        }
        self.open_dialog(dialog);
        if inner {
            let said = self.say(
                "子模块里还没推送的提交也会删掉，找不回来。",
                "Commits in its submodules that were not pushed are gone for good.",
            );
            self.dialog_failed(said.into());
        } else if let Some(refused) = refused {
            self.dialog_failed(refused);
        }
    }

    /// Asks once whether to delete several workspaces. Those that cannot be deleted stay.
    pub(super) fn delete_spaces(&mut self, ids: &[String]) {
        let spaces = ids.iter().filter_map(|it| self.space(it));
        let spaces = spaces.filter(|it| self.can_delete(it) && !it.is_folder());
        let spaces: Vec<Space> = spaces.cloned().collect();
        match spaces.as_slice() {
            [] => {
                let said = self.say("这些工作区都不能删除", "None of these can be deleted");
                self.complain(said);
            }
            [one] => self.delete_space(&one.clone()),
            _ => self.weigh(spaces, Self::ask_to_delete_several),
        }
    }

    fn ask_to_delete_several(&mut self, weighed: Vec<(Space, Loss)>) {
        let count = weighed.len();
        let title = if self.chinese {
            format!("删除 {count} 个工作区？")
        } else {
            format!("Delete {count} workspaces?")
        };
        let lines = weighed.iter().map(|(space, loss)| {
            let (changes, alone) = (loss.changes.len(), loss.alone_count);
            let mut told = Vec::new();
            if changes > 0 {
                told.push(if self.chinese {
                    format!("{changes} 项改动没有提交")
                } else {
                    format!("{changes} changes in no commit")
                });
            }
            if alone > 0 {
                told.push(if self.chinese {
                    format!("{alone} 个只有这里有的文件")
                } else {
                    format!("{alone} files nobody else has")
                });
            }
            let inner = loss.inner.len();
            if inner > 0 {
                told.push(if self.chinese {
                    format!("{inner} 个子模块，没推送的提交找不回来")
                } else {
                    format!("{inner} submodules, whose commits are lost if not pushed")
                });
            }
            let nested = loss.nested_paths().len();
            if nested > 0 {
                told.push(if self.chinese {
                    format!("里面还有 {nested} 个工作区")
                } else {
                    format!("{nested} workspaces inside")
                });
            }
            if told.is_empty() {
                space.name.clone()
            } else {
                format!("{} — {}", space.name, told.join(self.say("，", ", ")))
            }
        });
        let lines: Vec<String> = lines.collect();
        let unread = weighed.iter().filter(|it| it.1.last.is_object()).count();
        let loses = weighed.iter().any(|it| !it.1.told(self).is_empty());
        let about = if loses {
            self.say(
                "列出来的改动和文件会一起丢失。没有合并的分支会留着。",
                "Whatever is listed here is lost. Branches that are not merged are kept.",
            )
        } else {
            self.say(
                "它们的文件夹会删掉。没有合并的分支会留着。",
                "Their folders are deleted. Branches that are not merged are kept.",
            )
        };
        let next = weighed.iter().map(|(space, loss)| {
            let mut request = Self::request(space, loss);
            request["force"] = json!(true);
            (space.clone(), request)
        });
        let next: Vec<(Space, Value)> = next.collect();
        let mut dialog = Dialog::new(&title, self.say("删除", "Delete"), move |desk, _| {
            desk.close_dialog();
            desk.picks.clear();
            desk.remove_all(Leaving {
                next: next.clone().into(),
                several: true,
                ..Leaving::default()
            });
        });
        dialog.detail = format!("{about}\n\n{}", lines.join("\n"));
        if unread > 0 {
            dialog.detail += &format!("\n\n{}", self.about_unread_scripts(unread, false));
        }
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    // ---- doing it ----

    /// Deletes workspaces while the user goes on with something else.
    fn remove_all(&mut self, all: Leaving) {
        let ids = all.next.iter().map(|it| it.0.id.clone());
        self.leaving.extend(ids);
        self.remove_next(all);
    }

    fn remove_next(&mut self, mut all: Leaving) {
        let Some((space, request)) = all.next.pop_front() else {
            return self.all_removed(&all);
        };
        let asked = request.clone();
        let remove = "worktrees:remove";
        self.client.ask(remove, vec![request], move |desk, done| {
            desk.leaving.remove(&space.id);
            match done {
                Ok(done) => {
                    let nested = done["nestedPreservedBranches"].as_array();
                    let kept = nested.into_iter().flatten();
                    let kept = kept.chain([&done["preservedBranch"]]);
                    let kept = kept.filter_map(|it| it["branchName"].as_str());
                    let kept = kept.map(|it| (space.id.clone(), it.to_owned()));
                    all.kept.extend(kept);
                    if desk.workspace.as_deref() == Some(space.id.as_str()) {
                        desk.workspace = None;
                    }
                    desk.load_spaces(&space.project);
                }
                Err(error) if !all.several => return desk.refused(space, asked, error),
                Err(error) => all.failed.push((space.name, error)),
            }
            desk.remove_next(all);
        });
    }

    /// A single workspace was not deleted. The user can insist, if that helps.
    fn refused(&mut self, space: Space, mut request: Value, error: String) {
        let known = WAIVERS.iter().find(|it| error.contains(it.0));
        let waives = known.map(|it| it.1).filter(|it| request[*it] != true);
        let Some(waives) = waives else {
            return self.complain(format!("{}: {error}", space.name));
        };
        request[waives] = json!(true);
        // Whatever happens next, the project's last script has had its turn.
        request["skipArchive"] = json!(true);
        if !self.is_covered() {
            let loss = Loss::default();
            return self.ask_to_delete(&space, &loss, Some(request), Some(error));
        }
        // They are busy with something else by now.
        let title = self.say("仍然删除…", "Delete It All the Same…");
        let why = error.clone();
        let insist = on(move |desk: &mut Self| {
            let (request, why) = (request.clone(), why.clone());
            desk.ask_to_delete(&space, &Loss::default(), Some(request), Some(why));
        });
        self.warn(error, Some((title.into(), insist)));
    }

    fn all_removed(&mut self, all: &Leaving) {
        self.tell_kept_branches(&all.kept);
        if all.failed.is_empty() {
            return;
        }
        let count = all.failed.len();
        let title = if self.chinese {
            format!("{count} 个工作区没有删掉：")
        } else {
            format!("{count} workspaces were not deleted:")
        };
        let lines = all.failed.iter().map(|(name, why)| {
            let why = why.lines().next().unwrap_or_default();
            format!("{name}: {why}")
        });
        let lines: Vec<String> = lines.collect();
        self.complain(format!("{title}\n{}", lines.join("\n")));
    }

    /// Scripts that came with workspaces run only once the user has read them.
    fn about_unread_scripts(&self, count: usize, is_done: bool) -> String {
        match (is_done, self.chinese) {
            (false, true) => format!("{count} 个自带删除前的脚本，你没看过，不会运行。要运行就单独删它。"),
            (false, false) => format!(
                "{count} came with a script to run first that you have not read. It does not run, unless you delete that one by itself."
            ),
            (true, true) => format!("{count} 个工作区自带删除前的脚本，你没看过，所以没有运行"),
            (true, false) => {
                format!("{count} came with a script that you have not read, so it did not run")
            }
        }
    }

    pub(super) fn tell_unread_scripts(&mut self, count: usize) {
        if count > 0 {
            self.tell(self.about_unread_scripts(count, true), None);
        }
    }

    /// Git keeps the branch of a workspace that is gone when its commits are nowhere else.
    pub(super) fn tell_kept_branches(&mut self, all: &[(String, String)]) {
        if all.is_empty() {
            return;
        }
        let names: Vec<&str> = all.iter().map(|it| it.1.as_str()).collect();
        let names = names.join(self.say("、", ", "));
        let said = if self.chinese {
            format!("工作区删掉了。分支 {names} 还没有合并，所以留着")
        } else {
            format!("The workspace is gone. Its branch {names} is not merged, and was kept")
        };
        let all = all.to_vec();
        let delete = on(move |desk: &mut Self| {
            for (workspace, branch) in &all {
                let request = json!({ "worktreeId": workspace, "branchName": branch });
                let delete = "worktrees:forceDeletePreservedBranch";
                desk.client.ask(delete, vec![request], |desk, done| {
                    if let Err(error) = done {
                        desk.complain(error);
                    }
                });
            }
        });
        let title = self.say("分支也删掉", "Delete It Too");
        self.tell(said, Some((title.into(), delete)));
    }

    fn delete_folder(&mut self, space: &Space, folder: String) {
        let id = space.id.clone();
        let mut dialog = Dialog::new(
            self.say("删除文件夹工作区？", "Delete this folder workspace?"),
            self.say("删除", "Delete"),
            move |desk, _| {
                let request = json!({ "folderWorkspaceId": folder });
                let id = id.clone();
                desk.client.ask(
                    "folderWorkspaces:delete",
                    vec![request],
                    move |desk, done| match done {
                        Ok(_) => {
                            desk.close_dialog();
                            if desk.workspace.as_ref() == Some(&id) {
                                desk.workspace = None;
                            }
                        }
                        Err(error) => desk.dialog_failed(error),
                    },
                );
            },
        );
        dialog.detail = format!(
            "{}\n{}\n{}",
            space.name,
            space.path,
            self.say(
                "里面的终端会关掉，文件夹和文件都还在。",
                "Its terminals are closed. The folder and its files stay.",
            )
        );
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    pub(super) fn delete_current_space(&mut self) {
        if self.picks.any {
            let picked = self.picks.all().to_vec();
            return self.delete_spaces(&picked);
        }
        let Some(space) = self.current_space().cloned() else {
            return;
        };
        if self.can_delete(&space) {
            self.delete_space(&space);
        } else {
            let said = self.say(
                "这是项目自己的目录，不能在这里删除",
                "This is the project's own folder, which cannot be deleted here",
            );
            self.complain(said);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_what_is_lost_once() {
        let status = json!({ "entries": [
            { "path": "b", "area": "staged" }, { "path": "a", "area": "untracked" },
            { "path": "b", "area": "unstaged" }, { "path": "inner/", "area": "untracked" },
        ] });
        let alone = json!({
            "count": 9, "samplePaths": [".env"], "submodules": ["lib"], "submodulesAtRisk": ["lib"],
        });
        let nested = json!([{ "path": "/w/inner", "id": "p::/w/inner" }]);
        let loss = Loss::read("/w", &status, &alone, nested);
        assert_eq!(loss.changes, ["a", "b"]);
        assert_eq!((loss.alone.len(), loss.alone_count), (1, 9));
        assert_eq!(
            (loss.nested_paths(), loss.inner.len()),
            (vec!["/w/inner"], 1)
        );
        let nothing = Loss::read("/w", &Value::Null, &Value::Null, Value::Null);
        assert_eq!(nothing, Loss::default());
    }
}
