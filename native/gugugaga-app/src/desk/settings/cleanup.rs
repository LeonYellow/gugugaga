//! Workspaces nobody needs any more, and how much room they and old chats take. Nothing is deleted
//! before the user has seen what goes.

use gugugaga_kit::element::*;
use serde_json::{json, Value};

use super::{changed, table::Said, written};
use crate::backend::{new_id, now};
use crate::desk::parts::*;
use crate::desk::sidebar::since;
use crate::desk::Desk;

#[derive(Default)]
pub struct CleanupState {
    /// What the rules would do, once somebody asked.
    preview: Option<Vec<Value>>,
    looking: bool,
    deleting: bool,
    /// How large each workspace is.
    space: Value,
    measuring: Option<String>,
    progress: String,
    chats: u64,
    codex: u64,
}

const RULES: [(&str, Said, Said); 4] = [
    (
        "merged",
        ("已经合并的", "Merged"),
        (
            "提交都已经在基准分支里了",
            "All their commits are in the base branch",
        ),
    ),
    (
        "unchanged",
        ("没有改动的", "Without Changes"),
        (
            "没有未提交的内容，也没有自己的提交",
            "Nothing uncommitted, and no commits of their own",
        ),
    ),
    (
        "inactive",
        ("很久没用的", "Not Used for Long"),
        (
            "没有未提交、未推送的内容",
            "Nothing uncommitted or not pushed",
        ),
    ),
    (
        "automationRuns",
        ("自动化跑完留下的", "Left by Automations"),
        (
            "那次运行已经结束，也没有未提交、未推送的内容",
            "Their run is over, and nothing in them is uncommitted or not pushed",
        ),
    ),
];

/// Whose rules they are.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Whose {
    Everyone,
    /// Those of the project whose page is shown.
    Project,
}

/// Bytes as the Finder counts them.
pub fn size(bytes: u64) -> String {
    let bytes = bytes as f64;
    match bytes {
        it if it >= 1e9 => format!("{:.1} GB", it / 1e9),
        it if it >= 1e6 => format!("{:.0} MB", it / 1e6),
        it if it >= 1e3 => format!("{:.0} KB", it / 1e3),
        it => format!("{it:.0} B"),
    }
}

/// What a rule is called where it is the reason that a workspace goes.
fn reason_of(rule: &str) -> &str {
    match rule {
        "automationRuns" => "automation-run",
        other => other,
    }
}

/// Why a workspace stays.
fn why(cause: &str) -> Said {
    match cause {
        "pinned" => ("置顶了", "It is pinned"),
        "waiting" => ("还没到时间", "Not long enough yet"),
        "recently-active" => ("刚刚还在用", "It was used just now"),
        "active-workspace" => ("正开着", "It is open"),
        "agent-running" => ("里面有 Agent", "An agent is in there"),
        "terminal-running" | "terminal-unknown" => ("里面有命令在跑", "A command runs in there"),
        "unsaved-editor-changes" => ("有没保存的文件", "It has unsaved files"),
        "uncommitted-changes" => ("有没提交的改动", "It has uncommitted changes"),
        "unpushed-commits" => ("有没推送的提交", "It has commits that were not pushed"),
        "ignored-files" => ("有被忽略的本地文件", "It has local files that git ignores"),
        "nested-workspaces" => ("里面还有别的工作区", "Another workspace is inside"),
        "open-pr" => ("PR 还开着", "Its pull request is open"),
        "locked-by-git" => ("被 Git 锁住了", "Git has it locked"),
        "git-unknown" => ("看不出 Git 的状态", "Its state in git is not known"),
        _ => ("不符合规则", "No rule fits"),
    }
}

impl Desk {
    pub(super) fn load_cleanup(&mut self) {
        let cached = "workspaceSpace:getCachedAnalysis";
        self.client.ask(cached, vec![], |desk, told| {
            desk.settings_view.cleanup.space = told.unwrap_or_default();
        });
        let chats = "workspaceCleanup.gugugagaChatHistoryDiskUsage";
        self.client.call(chats, json!({}), |desk, told| {
            desk.settings_view.cleanup.chats =
                told.unwrap_or_default()["bytes"].as_u64().unwrap_or(0);
        });
        let codex = "workspaceCleanup.codexHistoryDiskUsage";
        self.client.call(codex, json!({}), |desk, told| {
            desk.settings_view.cleanup.codex =
                told.unwrap_or_default()["bytes"].as_u64().unwrap_or(0);
        });
    }

    fn rules(&self) -> &Value {
        &self.settings["workspaceCleanupPolicy"]
    }

    fn change_rule(&mut self, whose: Whose, rule: &str, value: Value) {
        if whose == Whose::Project {
            let key = format!("workspaceCleanupPolicy.rules.{rule}");
            return self.change_project(&key, value);
        }
        let key = format!("workspaceCleanupPolicy.{rule}");
        let updates = changed(&self.settings, &key, value);
        self.change_settings(updates);
        // What was shown followed from other rules.
        self.settings_view.cleanup.preview = None;
    }

    fn preview_cleanup(&mut self) {
        let own = &mut self.settings_view.cleanup;
        (own.looking, own.preview) = (true, None);
        self.report_unsaved();
        let request = json!({ "rules": self.rules() });
        self.client
            .call("workspaceCleanup.preview", request, |desk, told| {
                let own = &mut desk.settings_view.cleanup;
                own.looking = false;
                match told {
                    Ok(told) => {
                        own.preview = Some(told["rows"].as_array().cloned().unwrap_or_default())
                    }
                    Err(error) => desk.complain(error),
                }
            });
    }

    fn doomed(&self) -> Vec<&Value> {
        let rows = self.settings_view.cleanup.preview.iter().flatten();
        rows.filter(|it| it["evaluation"]["action"] == "delete")
            .collect()
    }

    fn clean_up(&mut self) {
        let doomed = self.doomed();
        let ids: Vec<Value> = doomed.iter().map(|it| it["worktreeId"].clone()).collect();
        let names: Vec<String> = doomed
            .iter()
            .map(|it| written(&it["displayName"]))
            .collect();
        // Whatever is only there now, and was told of, may go.
        let known = doomed.iter().filter_map(|it| {
            let state = it["ignoredFiles"]["state"].as_str()?;
            Some((written(&it["worktreeId"]), json!(state)))
        });
        let known: serde_json::Map<String, Value> = known.collect();
        let alone = doomed.iter().filter_map(|it| {
            let about = self.about_ignored(it)?;
            Some(format!("{}：{about}", written(&it["displayName"])))
        });
        let alone: Vec<String> = alone.collect();
        let title = if self.chinese {
            format!("删除这 {} 个工作区？", ids.len())
        } else {
            format!("Delete {} Workspaces?", ids.len())
        };
        let mut dialog = Dialog::new(&title, self.say("删除", "Delete"), move |desk, _| {
            desk.close_dialog();
            desk.settings_view.cleanup.deleting = true;
            desk.report_unsaved();
            let request =
                json!({ "rules": desk.rules(), "worktreeIds": ids, "knownLocalFiles": known });
            desk.client
                .call("workspaceCleanup.applyRules", request, |desk, told| {
                    desk.settings_view.cleanup.deleting = false;
                    match told {
                        Ok(told) => desk.cleaned_up(&told),
                        Err(error) => desk.complain(error),
                    }
                });
        });
        let names = names.join(self.say("、", ", "));
        let about = self.say(
            "文件夹会从磁盘上删除，没合并的分支会留着。删之前每个都会再检查一遍，有新改动的会跳过。",
            "Their folders go from the disk; branches that are not merged stay. Each is checked again first, and skipped if something changed.",
        );
        dialog.detail = format!("{names}\n\n{about}");
        if !alone.is_empty() {
            let about = self.say(
                "这些被 git 忽略的文件只有那里有，会丢失：",
                "Git ignores these files, and they are nowhere else. They are lost:",
            );
            dialog.detail += &format!("\n\n{about}\n{}", alone.join("\n"));
        }
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    /// What git ignores in a workspace and nobody else has.
    fn about_ignored(&self, row: &Value) -> Option<String> {
        let files = &row["ignoredFiles"];
        let count = files["count"].as_u64().filter(|it| *it > 0)?;
        let names = files["samplePaths"].as_array().into_iter().flatten();
        let names: Vec<&str> = names.filter_map(Value::as_str).take(3).collect();
        let named = names.join(self.say("、", ", "));
        Some(match (count > names.len() as u64, self.chinese) {
            (false, _) => named,
            (true, true) => format!("{named} 等 {count} 个"),
            (true, false) => format!("{named} and others, {count} in all"),
        })
    }

    fn cleaned_up(&mut self, told: &Value) {
        let number = |name: &str| told[name].as_u64().unwrap_or(0);
        let freed = size(number("freedBytes"));
        let said = if self.chinese {
            format!("删除了 {} 个工作区，腾出 {freed}", number("deleted"))
        } else {
            format!("Deleted {} workspaces and freed {freed}", number("deleted"))
        };
        self.tell(said, None);
        self.tell_unread_scripts(number("scriptsNotRun") as usize);
        self.load_projects();
        self.preview_cleanup();
    }

    /// Tells the backend which workspaces have files that were not saved, so that it keeps them.
    pub(in crate::desk) fn report_unsaved(&mut self) {
        let unsaved = self.unsaved_workspaces();
        let request = json!({ "reporterId": "desk", "worktreeIds": unsaved });
        let report = "workspaceCleanup.reportUnsavedEditors";
        self.client.call(report, request, |_, _| {});
    }

    fn measure(&mut self) {
        let own = &mut self.settings_view.cleanup;
        if own.measuring.take().is_some() {
            return self.client.tell("workspaceSpace:cancel", Value::Null);
        }
        let id = new_id();
        own.measuring = Some(id.clone());
        own.progress.clear();
        let request = json!({ "scanId": id });
        let measure = "workspaceSpace:analyze";
        self.client.ask(measure, vec![request], move |desk, told| {
            let own = &mut desk.settings_view.cleanup;
            if own.measuring.as_ref() != Some(&id) {
                return;
            }
            own.measuring = None;
            match told {
                Ok(told) if told["ok"] == true => own.space = told["analysis"].clone(),
                Ok(_) => {}
                Err(error) => desk.complain(error),
            }
        });
    }

    pub(in crate::desk) fn hear_measuring(&mut self, news: &Value) {
        let own = &mut self.settings_view.cleanup;
        if own.measuring.is_some() {
            own.progress = format!(
                "{}/{}  {}",
                news["scannedWorktreeCount"].as_u64().unwrap_or(0),
                news["totalWorktreeCount"].as_u64().unwrap_or(0),
                written(&news["currentWorktreeDisplayName"])
            );
        }
    }

    pub(super) fn cleanup_parts(&self) -> Vec<Element> {
        let title = self.say("自己挑要删的", "Pick Them Yourself");
        let about = self.say(
            "看每个工作区里有没有没提交、没推送的内容，选好再删",
            "See what is not committed or not pushed in each, and delete those you choose",
        );
        let look = self.say("检查工作区…", "Review Workspaces…");
        let look = button(&self.theme, look, Kind::Secondary, on(Self::open_tidying));
        let mut parts = vec![
            self.settings_part("", vec![self.settings_row(title, about, vec![look])]),
            self.rule_part(),
        ];
        parts.extend(self.preview_part());
        parts.push(self.space_part());
        let own = &self.settings_view.cleanup;
        let rows = vec![
            self.size_row(
                self.say("咕咕嘎嘎的聊天记录", "Chats of This App"),
                self.say(
                    "在历史会话里可以逐个删除",
                    "They can be deleted one by one in the session history",
                ),
                own.chats,
            ),
            self.size_row(
                self.say("Codex 的会话记录", "Sessions of Codex"),
                "~/.codex/sessions",
                own.codex,
            ),
        ];
        parts.push(self.settings_part(self.say("对话记录", "Conversations"), rows));
        parts
    }

    fn size_row(&self, title: &str, about: &str, bytes: u64) -> Element {
        let told = words(size(bytes), 12.5, self.theme.foreground);
        self.settings_row(title, about, vec![told])
    }

    fn rule_rows(&self, rules: &Value, whose: Whose) -> Vec<Element> {
        let mut rows = Vec::new();
        for (rule, title, about) in RULES {
            let mut controls = Vec::new();
            let on = rules[rule]["enabled"] == true;
            if let Some(days) = rules[rule]["afterDays"].as_u64().filter(|_| on) {
                controls.push(self.days(whose, rule, days));
            }
            let title = self.say(title.0, title.1);
            controls.push(
                switch(Switch {
                    on,
                    enabled: true,
                    changed: Some(hears(move |desk: &mut Self, on: bool| {
                        desk.change_rule(whose, &format!("{rule}.enabled"), json!(on));
                    })),
                })
                .name(title),
            );
            rows.push(self.settings_row(title, self.say(about.0, about.1), controls));
        }
        let keeps = rules["keepWhen"] == "any-local-files";
        let title = self.say(
            "有被忽略的本地文件就留着",
            "Keep Those with Local Files Git Ignores",
        );
        let about = self.say(
            "比如 .env。删掉后找不回来；node_modules 这类不算",
            "Such as .env, which cannot be brought back. node_modules and the like do not count",
        );
        let keep = switch(Switch {
            on: keeps,
            enabled: true,
            changed: Some(hears(move |desk: &mut Self, on: bool| {
                let when = if on { "any-local-files" } else { "uncommitted" };
                desk.change_rule(whose, "keepWhen", json!(when));
            })),
        });
        rows.push(self.settings_row(title, about, vec![keep.name(title)]));
        rows
    }

    fn rule_part(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.cleanup;
        let mut rows = self.rule_rows(self.rules(), Whose::Everyone);
        let about = self.say(
            "置顶的、正开着的、有东西在跑的，以及有未提交、未推送内容的，永远不会删。不会自动运行",
            "Never those that are pinned, open, at work, or hold anything uncommitted or not pushed. Nothing runs by itself",
        );
        let look = if own.looking {
            spinner(14.0)
        } else {
            let title = self.say("看看会删哪些", "See What Would Go");
            button(theme, title, Kind::Secondary, on(Self::preview_cleanup))
        };
        rows.push(self.settings_row("", about, vec![look]));
        self.settings_part(self.say("清理哪些工作区", "Workspaces to Clean Up"), rows)
    }

    /// The rules of one project: those of all, its own, or none.
    pub(super) fn project_rules_part(&self, policy: &Value) -> Element {
        let mode = policy["mode"].as_str().unwrap_or("global");
        let title = self.say("用哪些规则", "By Which Rules");
        let about = match mode {
            "off" => self.say(
                "清理时跳过这个项目",
                "It is left out when workspaces are cleaned up",
            ),
            "custom" => self.say("只用在这个项目上", "Only for this project"),
            _ => self.say(
                "按“清理和空间”里的规则",
                "By the rules under “Cleanup and Space”",
            ),
        };
        let all = [
            ("global", self.say("和其他的一样", "As Everywhere")),
            ("custom", self.say("自己的", "Its Own")),
            ("off", self.say("不清理", "None")),
        ];
        let chosen = all
            .iter()
            .find(|it| it.0 == mode)
            .map_or("global", |it| it.0);
        let choose = self.segments(title, &all, chosen, |desk, mode| {
            let policy = match mode {
                "off" => json!({ "mode": "off" }),
                // It begins with those there are for all.
                "custom" => json!({ "mode": "custom", "rules": desk.rules() }),
                _ => Value::Null,
            };
            desk.change_project("workspaceCleanupPolicy", policy);
        });
        let mut rows = vec![self.settings_row(title, about, vec![choose])];
        if mode == "custom" {
            rows.extend(self.rule_rows(&policy["rules"], Whose::Project));
        }
        self.settings_part(self.say("清理工作区", "Cleaning Up Workspaces"), rows)
    }

    fn days(&self, whose: Whose, rule: &'static str, days: u64) -> Element {
        let theme = &self.theme;
        let turn = |sign: &str, hint: &str, days: u64| {
            let act = on(move |desk: &mut Self| {
                desk.change_rule(whose, &format!("{rule}.afterDays"), json!(days));
            });
            symbol(theme, sign, &format!("{rule} {hint}"), act)
        };
        // Long times go in larger steps.
        let step = if days >= 14 { 7 } else { 1 };
        let unit = self.say("天后", "days");
        row([
            turn(
                "minus",
                self.say("减", "less"),
                days.saturating_sub(step).max(1),
            ),
            words(format!("{days} {unit}"), 12.5, theme.foreground),
            turn(
                "plus",
                self.say("加", "more"),
                days + if days >= 14 { 7 } else { 1 },
            ),
        ])
        .gap(2.0)
    }

    fn preview_part(&self) -> Option<Element> {
        let theme = &self.theme;
        let own = &self.settings_view.cleanup;
        let all = own.preview.as_ref()?;
        let doomed = self.doomed().len();
        let mut rows: Vec<Element> = Vec::new();
        for it in all {
            let evaluation = &it["evaluation"];
            let goes = evaluation["action"] == "delete";
            let cause = written(&evaluation["cause"]);
            if !goes
                && matches!(
                    cause.as_str(),
                    "not-removable" | "project-off" | "rules-off" | "no-rule-matched"
                )
            {
                continue;
            }
            let (told, color) = if goes {
                let known = RULES
                    .iter()
                    .find(|rule| reason_of(rule.0) == evaluation["reason"]);
                let told = known.map_or(("会删除", "Goes"), |it| it.1);
                (told, theme.destructive)
            } else {
                (why(&cause), theme.muted_foreground)
            };
            let name = format!(
                "{} / {}",
                written(&it["repoName"]),
                written(&it["displayName"])
            );
            let sign = icon(if goes { "trash" } else { "checkmark.shield" }, 12.0, color);
            let told = words(self.say(told.0, told.1), 12.0, color);
            let lost = self.about_ignored(it).filter(|_| goes);
            let lost =
                lost.map(|it| format!("{} {it}", self.say("会丢失只有这里有的", "Lost with it:")));
            rows.push(self.settings_row(&name, &lost.unwrap_or_default(), vec![told, sign]));
        }
        if rows.is_empty() {
            let none = self.say("没有可以清理的工作区", "There is nothing to clean up");
            rows.push(self.settings_row(none, "", vec![]));
        }
        if doomed > 0 {
            let title = if self.chinese {
                format!("删除这 {doomed} 个…")
            } else {
                format!("Delete These {doomed}…")
            };
            let act = if own.deleting {
                spinner(14.0)
            } else {
                button(theme, &title, Kind::Destructive, on(Self::clean_up))
            };
            rows.push(self.settings_row("", "", vec![act]));
        }
        Some(self.settings_part(self.say("按这些规则", "By These Rules"), rows))
    }

    fn space_part(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.cleanup;
        let space = &own.space;
        let title = if own.measuring.is_some() {
            self.say("停下", "Stop")
        } else {
            self.say("量一下", "Measure")
        };
        let act = button(theme, title, Kind::Secondary, on(Self::measure));
        let told = match (&own.measuring, space["scannedAt"].as_u64()) {
            (Some(_), _) => own.progress.clone(),
            (None, None) => String::new(),
            (None, Some(at)) => {
                let all = size(space["totalSizeBytes"].as_u64().unwrap_or(0));
                let at = since(self.chinese, at, now());
                if self.chinese {
                    format!("一共 {all}，{at}量的")
                } else {
                    format!("{all} in all, measured {at}")
                }
            }
        };
        let mut controls = Vec::new();
        if own.measuring.is_some() {
            controls.push(spinner(14.0));
        }
        controls.push(act);
        let title = self.say("每个工作区占多少", "How Large Each Workspace Is");
        let mut rows = vec![self.settings_row(title, &told, controls)];
        let mut all: Vec<&Value> = space["worktrees"]
            .as_array()
            .into_iter()
            .flatten()
            .collect();
        all.sort_by_key(|it| std::cmp::Reverse(it["sizeBytes"].as_u64()));
        for it in all.into_iter().take(40) {
            let id = written(&it["worktreeId"]);
            let name = format!(
                "{} / {}",
                written(&it["repoDisplayName"]),
                written(&it["displayName"])
            );
            let largest = it["topLevelItems"].as_array().into_iter().flatten().take(3);
            let largest = largest.map(|it| {
                let bytes = it["sizeBytes"].as_u64().unwrap_or(0);
                format!("{} {}", written(&it["name"]), size(bytes))
            });
            let about = largest.collect::<Vec<_>>().join("  ·  ");
            let bytes = it["sizeBytes"].as_u64().unwrap_or(0);
            let mut controls = vec![words(size(bytes), 12.5, theme.foreground)];
            if let Some(known) = self.space(&id).filter(|_| it["canDelete"] == true).cloned() {
                let hint = format!("{} {name}", self.say("删除", "Delete"));
                let delete = on(move |desk: &mut Self| desk.delete_space(&known));
                controls.push(symbol(theme, "trash", &hint, delete));
            }
            rows.push(self.settings_row(&name, &about, controls));
        }
        self.settings_part(self.say("磁盘空间", "Disk Space"), rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_sizes() {
        let told = [12, 4_096, 5_600_000, 12_340_000_000].map(size);
        assert_eq!(told, ["12 B", "4 KB", "6 MB", "12.3 GB"]);
    }
}
