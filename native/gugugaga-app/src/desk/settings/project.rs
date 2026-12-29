//! What applies to one project only: where its workspaces begin, and what runs when one is made.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};

use super::mark::MarkState;
use super::servers::ServersState;
use super::{changed, written};
use crate::backend::FORMATTED;
use crate::desk::parts::*;
use crate::desk::Desk;

#[derive(Default)]
pub struct ProjectState {
    /// The project as the backend keeps it.
    pub(super) about: Value,
    /// Its default branch, and the branches there are.
    base: String,
    branches: Vec<String>,
    /// What its `gugugaga.yaml` says.
    shared: Value,
    /// Scripts other programs have for the same.
    others: Vec<Value>,
    /// Workspaces somebody else made, which are not in the sidebar.
    foreign: Vec<Value>,
    /// Parts of the project a workspace can be made of.
    presets: Vec<Value>,
    /// What an agent is told that begins with an issue.
    issue: Value,
    /// The accounts `gh` knows on the site the project is on.
    accounts: Vec<Value>,
    syncing: bool,
    pub(super) mark: MarkState,
    pub(super) servers: ServersState,
}

impl Desk {
    pub(super) fn load_project(&mut self) {
        let Some(id) = self.settings_view.project.clone() else {
            return;
        };
        self.settings_view.about = ProjectState::default();
        self.read_project();
        let request = json!({ "repoId": id });
        let ask =
            |desk: &Self, channel: &str, request: Value, hear: fn(&mut ProjectState, Value)| {
                desk.client.ask(channel, vec![request], move |desk, told| {
                    hear(&mut desk.settings_view.about, told.unwrap_or_default());
                });
            };
        ask(
            self,
            "repos:getBaseRefDefault",
            request.clone(),
            |own, told| {
                own.base = written(&told["defaultBaseRef"]);
            },
        );
        ask(self, "hooks:check", request.clone(), |own, told| {
            own.shared = told["hooks"].clone()
        });
        ask(
            self,
            "hooks:inspectSetupScriptImports",
            request,
            |own, told| {
                own.others = told.as_array().cloned().unwrap_or_default();
            },
        );
        let request = json!({ "repoId": id, "query": "", "limit": 60 });
        ask(self, "repos:searchBaseRefs", request, |own, told| {
            let all = told.as_array().into_iter().flatten();
            own.branches = all.map(written).collect();
        });
        self.read_parts();
        self.read_servers();
    }

    /// What else there is of a project: workspaces of others, presets, and words for issues.
    fn read_parts(&mut self) {
        let request = json!({ "repoId": self.settings_view.project });
        let ask = |channel: &str, hear: fn(&mut ProjectState, Value)| {
            self.client
                .ask(channel, vec![request.clone()], move |desk, told| {
                    hear(&mut desk.settings_view.about, told.unwrap_or_default());
                });
        };
        ask("worktrees:listDetected", |own, told| {
            let all = told["worktrees"].as_array().into_iter().flatten();
            let foreign = all.filter(|it| it["ownership"] == "external" && it["imported"] != true);
            own.foreign = foreign.cloned().collect();
        });
        ask("sparsePresets:list", |own, told| {
            own.presets = told.as_array().cloned().unwrap_or_default();
        });
        ask("hooks:readIssueCommand", |own, told| own.issue = told);
    }

    /// GitHub account binding is unavailable without GitHub integration.
    fn use_account(&mut self, account: Option<Value>) {
        if account.is_none() {
            return self.change_project("ghAccount", Value::Null);
        }
        let said = self.say(
            "咕咕嘎嘎未包含 GitHub 集成",
            "GitHub integration is not included in GuguGaga",
        );
        self.complain(said);
    }

    fn sync_fork(&mut self) {
        let folder = self.settings_view.about.about["path"].clone();
        self.settings_view.about.syncing = true;
        let request = json!({ "worktreePath": folder });
        self.client.ask("git:syncFork", vec![request], |desk, told| {
            desk.settings_view.about.syncing = false;
            let told = match told {
                Ok(told) => told,
                Err(error) => return desk.complain(error),
            };
            let branch = written(&told["branchName"]);
            let count = told["behind"].as_u64().unwrap_or(0);
            let said = match (written(&told["status"]).as_str(), written(&told["reason"]).as_str()) {
                ("synced", _) if desk.chinese => format!("{branch} 跟上了上游的 {count} 个提交"),
                ("synced", _) => format!("{branch} has the {count} new commits of upstream now"),
                ("up-to-date", _) => desk.say("已经和上游一样新", "It is as new as upstream").into(),
                (_, "missing-upstream") => desk
                    .say(
                        "没有叫 upstream 的远程仓库。先用 git remote add upstream <地址> 加上",
                        "There is no remote called upstream. Add it with git remote add upstream <url>",
                    )
                    .into(),
                (_, "missing-origin") => desk
                    .say("没有叫 origin 的远程仓库", "There is no remote called origin")
                    .into(),
                (_, "diverged") => desk
                    .say(
                        "你的 Fork 有上游没有的提交，要自己合并",
                        "Your fork has commits of its own, so it has to be merged by hand",
                    )
                    .into(),
                (_, reason) => format!("{} {reason}", desk.say("没有同步：", "Not synced:")),
            };
            if told["status"] == "synced" || told["status"] == "up-to-date" {
                desk.tell(said, None);
            } else {
                desk.warn(said, None);
            }
        });
    }

    fn save_preset(&mut self) {
        let text = |name: &str| {
            let typed = self.settings_view.typed.get(&format!("preset:{name}"));
            typed.cloned().unwrap_or_default()
        };
        let folders = text("folders");
        let folders = folders.split([',', '，']).map(str::trim);
        let folders: Vec<&str> = folders.filter(|it| !it.is_empty()).collect();
        // One that is changed keeps its place in the workspaces that use it.
        let request = json!({
            "repoId": self.settings_view.project, "id": text("id"), "name": text("name"),
            "directories": folders,
        });
        self.client
            .ask("sparsePresets:save", vec![request], |desk, told| {
                let told = told.unwrap_or_else(|error| json!({ "message": error }));
                if let Some(said) = desk.why_no_preset(&told) {
                    return desk.complain(said);
                }
                desk.leave_preset();
                desk.read_parts();
            });
    }

    fn leave_preset(&mut self) {
        let typed = &mut self.settings_view.typed;
        typed.retain(|key, _| !key.starts_with("preset:"));
    }

    fn write_preset(&mut self, name: &str, text: String) {
        let typed = &mut self.settings_view.typed;
        typed.insert(format!("preset:{name}"), text);
    }

    fn pick_preset_folders(&mut self) {
        let Some(project) = self.settings_view.project.clone() else {
            return;
        };
        let known = self.settings_view.typed.get("preset:folders");
        let known = known.map(String::as_str).unwrap_or_default();
        let known = known.split([',', '，']).map(str::trim);
        let known = known.filter(|it| !it.is_empty()).map(ToOwned::to_owned);
        self.pick_folders(&project, known.collect(), |desk, folders| {
            desk.write_preset("folders", folders.join(", "));
        });
    }

    fn read_project(&mut self) {
        let id = self.settings_view.project.clone();
        self.client.ask("repos:list", vec![], move |desk, all| {
            let all = all.unwrap_or_default();
            let mut all = all.as_array().into_iter().flatten();
            let found = all.find(|it| it["id"].as_str() == id.as_deref());
            desk.settings_view.about.about = found.cloned().unwrap_or_default();
        });
    }

    pub(super) fn change_project(&mut self, key: &str, value: Value) {
        let own = &mut self.settings_view.about.about;
        let updates = changed(own, key, value);
        for (name, value) in updates.as_object().into_iter().flatten() {
            own[name] = value.clone();
        }
        let request = json!({ "repoId": self.settings_view.project, "updates": updates });
        self.client.tell("repos:update", request);
    }

    /// Saves a text of the project's page.
    pub(super) fn finish_project_text(&mut self, key: &str, text: &str) {
        let text = text.trim();
        if key == "issueCommand" {
            let request = json!({ "repoId": self.settings_view.project, "content": text });
            let write = "hooks:writeIssueCommand";
            return self
                .client
                .ask(write, vec![request], |desk, done| match done {
                    Ok(_) => desk.read_parts(),
                    Err(error) => desk.complain(error),
                });
        }
        if let Some(name) = key.strip_prefix("editorFormatter.") {
            let own = &self.settings_view.about.about["editorFormatter"];
            // Both are always there, which is what others that read it expect.
            let mut all = json!({ "command": written(&own["command"]), "include": own["include"] });
            all[name] = if name == "include" {
                let lines = text.lines().map(str::trim);
                json!(lines.filter(|it| !it.is_empty()).collect::<Vec<_>>())
            } else {
                json!(text)
            };
            if all["include"].as_array().is_none_or(Vec::is_empty) {
                all["include"] = json!([FORMATTED]);
            }
            return self.change_project("editorFormatter", all);
        }
        let value = match key {
            // A project always has a name.
            "displayName" if text.is_empty() => return,
            "symlinkPaths" => {
                let all = text.split([',', '，', '\n']).map(str::trim);
                json!(all.filter(|it| !it.is_empty()).collect::<Vec<_>>())
            }
            "worktreeBasePath" if text.is_empty() => Value::Null,
            _ => json!(text),
        };
        self.change_project(key, value);
    }

    fn project_field(&self, key: &str, shown: String, hint: &str) -> Field {
        let key = format!("project:{key}");
        let typed_text = self.settings_view.typed.get(&key).cloned();
        let mut field = typed(&self.theme, &typed_text.unwrap_or(shown), hint);
        let own = key.clone();
        field.changed = Some(hears(move |desk: &mut Self, text: String| {
            desk.settings_view.typed.insert(own.clone(), text);
        }));
        field.blurred = Some(hears(move |desk: &mut Self, ()| desk.finish_text(&key)));
        field
    }

    pub(super) fn project_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let own = &self.settings_view.about;
        let about = &own.about;
        if !about.is_object() {
            return vec![spinner(16.0)];
        }
        let line_field = |key: &str, name: &'static str, shown: String, hint: &str| {
            let field = gugugaga_kit::element::field(self.project_field(key, shown, hint));
            boxed(theme, field.name(name)).width(280.0)
        };
        let folder = written(&about["path"]);
        let shown = folder.clone();
        let reveal = on(move |desk: &mut Self| {
            desk.client.tell("shell:openInFileManager", json!(shown));
        });
        let title = self.say("名称", "Name");
        let name = line_field("displayName", title, written(&about["displayName"]), "");
        let place = self.say("位置", "Location");
        let reveal = button(
            theme,
            self.say("在访达中显示", "Reveal in Finder"),
            Kind::Secondary,
            reveal,
        );
        let mut parts = vec![self.settings_part(
            "",
            vec![
                self.settings_row(title, "", vec![name]),
                self.settings_row(place, &folder, vec![reveal]),
                self.hide_row(about),
            ],
        )];
        parts.push(self.mark_part());
        if about["kind"] == "folder" {
            return parts;
        }
        parts.push(self.beginning_part());
        parts.push(self.script_part());
        parts.push(self.formatter_part());
        parts.push(self.issue_part());
        parts.push(self.github_part());
        parts.push(self.servers_part());
        parts.push(self.preset_part());
        parts.push(self.foreign_part());
        // Nobody looks into those on other machines.
        if !about["connectionId"].is_string() {
            parts.push(self.project_rules_part(&about["workspaceCleanupPolicy"]));
        }
        parts
    }

    /// Where new workspaces of the project begin.
    fn beginning_part(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.about;
        let chosen = own.about["worktreeBaseRef"].as_str();
        let usual = format!("{} {}", self.say("默认", "Default"), own.base);
        let shown = chosen.map_or(usual, ToOwned::to_owned);
        let shown = words(shown, 12.5, theme.foreground).shrink();
        let items = menu(|desk| {
            let own = &desk.settings_view.about;
            let chosen = own.about["worktreeBaseRef"].as_str();
            let one = |title: &str, value: Value| -> Item {
                let checked = value.as_str() == chosen;
                let choose = item(title, move |desk| {
                    desk.change_project("worktreeBaseRef", value.clone());
                });
                choose.checked(checked).into()
            };
            let usual = format!("{} {}", desk.say("默认", "Default"), own.base);
            let mut items = vec![one(&usual, Value::Null), Item::Line];
            items.extend(own.branches.iter().map(|it| one(it, json!(it))));
            items
        });
        let title = self.say("从哪个分支开始", "Begin From");
        let about = self.say(
            "新工作区的起点，也是比较改动时的基准",
            "New workspaces start there, and changes are compared with it",
        );
        let base = self.settings_row(
            title,
            about,
            vec![chooser(theme, title, vec![shown], items)],
        );
        let title = self.say("工作区放在哪里", "Folder for Workspaces");
        let about = self.say(
            "留空就用“通用”里的；相对路径从项目文件夹算起",
            "Empty means the one under “General”. A relative path starts at the project",
        );
        let text = written(&own.about["worktreeBasePath"]);
        let field = field(self.project_field("worktreeBasePath", text, "../worktrees"));
        let folder = boxed(theme, field.name(title)).width(280.0);
        let folder = self.settings_row(title, about, vec![folder]);
        let title = self.say("一起用的本地文件", "Local Files to Share");
        let about = self.say(
            "新工作区里会链接到项目里的这些，用逗号隔开",
            "New workspaces link to these of the project. Separate them with commas",
        );
        let shared = own.about["symlinkPaths"].as_array().into_iter().flatten();
        let shared = shared.map(written).collect::<Vec<_>>().join(", ");
        let field = gugugaga_kit::element::field(self.project_field(
            "symlinkPaths",
            shared,
            ".env, node_modules",
        ));
        let shared = boxed(theme, field.name(title)).width(280.0);
        let shared = self.settings_row(title, about, vec![shared]);
        self.settings_part(
            self.say("新工作区", "New Workspaces"),
            vec![base, folder, shared],
        )
    }

    /// What an agent is told that begins with an issue or a pull request.
    fn issue_part(&self) -> Element {
        let theme = &self.theme;
        let issue = &self.settings_view.about.issue;
        let title = self.say("从 issue 开工时", "Beginning with an Issue");
        let shared = written(&issue["sharedContent"]);
        let hint = if shared.is_empty() {
            "{{artifact_url}}"
        } else {
            shared.as_str()
        };
        let mut field = self.project_field("issueCommand", written(&issue["localContent"]), hint);
        (field.multiline, field.mono, field.size) = (true, true, 12.0);
        let field = gugugaga_kit::element::field(field).name(title);
        let frame = row([field.min_height(36.0).max_height(140.0)]).align(Align::Start);
        let frame = frame.pad(8.0, 10.0, 8.0, 10.0).radius(7.0);
        let about = self.say(
            "先对 Agent 说的话。{{artifact_url}} 会换成它的地址，{{issue}} 换成编号；留空就把标题和地址给它",
            "What the agent is told first. {{artifact_url}} becomes its address and {{issue}} its number. Empty hands over the title and the address",
        );
        let told = column([
            words(about, 12.0, theme.muted_foreground).lines(3),
            frame.border(theme.border).background(theme.background),
        ]);
        let told = told.gap(6.0).pad(11.0, 14.0, 13.0, 14.0);
        self.settings_part(title, vec![told])
    }

    /// Who the user is on GitHub in this project, and how its pull requests begin.
    fn github_part(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.about;
        let usual = self.say("gh 正在用的账号", "The One gh Uses");
        let bound = own.about["ghAccount"]["user"].as_str();
        let shown = words(bound.unwrap_or(usual), 12.5, theme.foreground).shrink();
        let items = menu(move |desk| {
            let own = &desk.settings_view.about;
            let bound = own.about["ghAccount"]["user"].as_str();
            let choose = item(usual, |desk| desk.use_account(None));
            let mut items = vec![choose.checked(bound.is_none()).into(), Item::Line];
            items.extend(own.accounts.iter().map(|it| {
                let (user, account) = (written(&it["user"]), it.clone());
                let is_on = bound == Some(user.as_str());
                let choose = item(user, move |desk| desk.use_account(Some(account.clone())));
                Item::from(choose.checked(is_on))
            }));
            items
        });
        let title = self.say("GitHub 账号", "GitHub Account");
        let about = self.say(
            "gh 登录了几个账号时，这个项目的 PR 和 Issue 用哪一个。看板还是用 gh 正在用的",
            "Which of several accounts pull requests and issues of this project use. Boards keep to the one gh uses",
        );
        let account = chooser(theme, title, vec![shown], items);
        let mut rows = vec![self.settings_row(title, about, vec![account])];
        for (key, zh, en) in [
            ("draft", "新 PR 先建成草稿", "Begin Pull Requests as Drafts"),
            (
                "generateDetailsOnOpen",
                "让 AI 先写 PR 的标题和说明",
                "Let AI Write Pull Requests First",
            ),
            (
                "openAfterCreate",
                "PR 建好后在浏览器里打开",
                "Open New Pull Requests in the Browser",
            ),
        ] {
            let own = own.about["sourceControlAi"]["prCreationDefaults"][key].as_bool();
            let name = |desk: &Self, on: Option<bool>| match on {
                None => desk.say("和其他项目一样", "As in Other Projects"),
                Some(true) => desk.say("开", "On"),
                Some(false) => desk.say("关", "Off"),
            };
            let shown = words(name(self, own), 12.5, theme.foreground).shrink();
            let items = menu(move |desk| {
                let one = |on: Option<bool>| -> Item {
                    let choose = item(name(desk, on), move |desk| {
                        let key = format!("sourceControlAi.prCreationDefaults.{key}");
                        desk.change_project(&key, json!(on));
                    });
                    choose.checked(on == own).into()
                };
                vec![one(None), Item::Line, one(Some(true)), one(Some(false))]
            });
            let title = self.say(zh, en);
            rows.push(self.settings_row(
                title,
                "",
                vec![chooser(theme, title, vec![shown], items)],
            ));
        }
        self.settings_part("GitHub", rows)
    }

    /// Parts of a large project, for workspaces that need no more.
    fn preset_part(&self) -> Element {
        let theme = &self.theme;
        let mut rows = Vec::new();
        for preset in &self.settings_view.about.presets {
            let name = written(&preset["name"]);
            let folders = preset["directories"].as_array().into_iter().flatten();
            let folders: Vec<String> = folders.map(written).collect();
            let id = preset["id"].clone();
            let own = [
                ("id", written(&id)),
                ("name", name.clone()),
                ("folders", folders.join(", ")),
            ];
            let edit = on(move |desk: &mut Self| {
                for (name, text) in &own {
                    desk.write_preset(name, text.clone());
                }
            });
            let hint = format!("{} {name}", self.say("修改", "Change"));
            let edit = symbol(theme, "pencil", &hint, edit);
            let remove = on(move |desk: &mut Self| {
                let request = json!({ "repoId": desk.settings_view.project, "presetId": id });
                let remove = "sparsePresets:remove";
                desk.client
                    .ask(remove, vec![request], |desk, _| desk.read_parts());
            });
            let hint = format!("{} {name}", self.say("删除", "Delete"));
            let remove = symbol(theme, "trash", &hint, remove);
            rows.push(self.settings_row(&name, &folders.join("  "), vec![edit, remove]));
        }
        let text = |name: &str, title: &'static str, hint: &str, wide: f64| {
            let key = format!("preset:{name}");
            let shown = self.settings_view.typed.get(&key).cloned();
            let mut text = typed(theme, &shown.unwrap_or_default(), hint);
            text.changed = Some(hears(move |desk: &mut Self, text: String| {
                desk.settings_view.typed.insert(key.clone(), text);
            }));
            boxed(theme, field(text).name(title)).width(wide)
        };
        let typed_id = self.settings_view.typed.get("preset:id");
        let is_known = typed_id.is_some_and(|it| !it.is_empty());
        let title = if is_known {
            self.say("保存", "Save")
        } else {
            self.say("加上", "Add")
        };
        let add = button(theme, title, Kind::Secondary, on(Self::save_preset));
        let hint = self.say("选文件夹", "Choose Folders");
        let choose = symbol(theme, "folder", hint, on(Self::pick_preset_folders));
        let mut line = vec![
            text(
                "name",
                self.say("名字", "Name"),
                self.say("名字，如 前端", "Name, like Web"),
                150.0,
            ),
            text(
                "folders",
                self.say("文件夹", "Folders"),
                self.say("文件夹，用逗号隔开", "Folders, separated by commas"),
                300.0,
            )
            .grow(),
            choose,
            add.name("add preset"),
        ];
        if is_known {
            let hint = self.say("不改了", "Leave It");
            line.push(symbol(theme, "xmark", hint, on(Self::leave_preset)));
        }
        rows.push(row(line).gap(8.0).pad(9.0, 14.0, 9.0, 14.0));
        let title = self.say(
            "只检出一部分（新建工作区时可选）",
            "Parts of It (to Choose for a New Workspace)",
        );
        self.settings_part(title, rows)
    }

    /// Workspaces git knows and nobody made here, and what the project was forked from.
    fn foreign_part(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.about;
        let title = self.say("显示别处建的工作区", "Show Workspaces Made Elsewhere");
        let about = self.say(
            "用 git worktree 或别的程序建的",
            "With git worktree or another program",
        );
        let all = own.about["externalWorktreeVisibility"] == "show";
        let turn = switch(Switch {
            on: all,
            enabled: true,
            changed: Some(hears(|desk: &mut Self, on: bool| {
                let shows = if on { "show" } else { "hide" };
                desk.change_project("externalWorktreeVisibility", json!(shows));
            })),
        });
        let mut rows = vec![self.settings_row(title, about, vec![turn.name(title)])];
        for it in own.foreign.iter().filter(|_| !all) {
            let id = it["id"].clone();
            let project = written(&it["repoId"]);
            let add = on(move |desk: &mut Self| {
                let request = json!({ "worktreeId": id, "updates": { "imported": true } });
                let project = project.clone();
                let update = "worktrees:updateMeta";
                desk.client.ask(update, vec![request], move |desk, _| {
                    desk.load_spaces(&project);
                    desk.read_parts();
                });
            });
            let title = self.say("放进侧栏", "Put in the Sidebar");
            let name = written(&it["displayName"]);
            let add = button(theme, title, Kind::Secondary, add).name(format!("{title} {name}"));
            rows.push(self.settings_row(&name, &written(&it["path"]), vec![add]));
        }
        let title = self.say("这是一个 Fork", "If This Is a Fork");
        let about = self.say(
            "让默认分支跟上原来的仓库，再推送到你的 Fork",
            "Brings the default branch up to its upstream, and pushes it to your fork",
        );
        let sync = if own.syncing {
            spinner(14.0)
        } else {
            let title = self.say("和上游同步", "Sync with Upstream");
            button(theme, title, Kind::Secondary, on(Self::sync_fork))
        };
        rows.push(self.settings_row(title, about, vec![sync]));
        self.settings_part(self.say("仓库", "Repository"), rows)
    }

    /// Lines of code below what they are for. `shown` is what it says, and the hint.
    fn code_field(
        &self,
        key: &str,
        title: &'static str,
        about: &str,
        shown: (String, &str),
        high: f64,
    ) -> Element {
        let theme = &self.theme;
        let mut field = self.project_field(key, shown.0, shown.1);
        (field.multiline, field.mono, field.size) = (true, true, 12.0);
        let field = gugugaga_kit::element::field(field).name(title);
        let frame = row([field.min_height(high).max_height(180.0)]).align(Align::Start);
        let frame = frame.pad(8.0, 10.0, 8.0, 10.0).radius(7.0);
        column([
            words(title, 13.0, theme.foreground),
            words(about, 12.0, theme.muted_foreground).lines(3),
            frame.border(theme.border).background(theme.background),
        ])
        .gap(6.0)
        .pad(11.0, 14.0, 13.0, 14.0)
    }

    /// What a text goes through when it is saved.
    fn formatter_part(&self) -> Element {
        let own = &self.settings_view.about.about["editorFormatter"];
        let about = self.say(
            "在工作区文件夹里运行，从标准输入读文件，把排好的打印出来。${file} 和 ${relativeFile} 会换成路径，不要加 --write",
            "It runs in the workspace, reads the file from its input and prints it formatted. ${file} and ${relativeFile} become the path. Leave out --write",
        );
        let hint = "npx --no-install prettier --stdin-filepath ${file}";
        let shown = (written(&own["command"]), hint);
        let title = self.say("命令", "Command");
        let command = self.code_field("editorFormatter.command", title, about, shown, 18.0);
        let about = self.say(
            "一行一个，从工作区文件夹算起；前面加 ! 就不管它",
            "One in each line, beginning at the workspace. Those after a ! are left alone",
        );
        let include = own["include"].as_array().into_iter().flatten();
        let include: Vec<String> = include.map(written).collect();
        let title = self.say("哪些文件", "Files");
        let shown = (include.join("\n"), FORMATTED);
        let include = self.code_field("editorFormatter.include", title, about, shown, 18.0);
        let mut rows = vec![command, include];
        if self.settings["editorFormatOnSave"] != true {
            let title = self.say("保存时格式化还没打开", "Files Are Not Formatted Yet");
            let turn = on(|desk: &mut Self| {
                desk.change_settings(json!({ "editorFormatOnSave": true }));
            });
            let turn = button(
                &self.theme,
                self.say("打开", "Turn On"),
                Kind::Secondary,
                turn,
            );
            rows.push(self.settings_row(title, "", vec![turn.name("format on save")]));
        }
        self.settings_part(self.say("保存时格式化", "Formatting When Saving"), rows)
    }

    /// What runs when a workspace is made, and before it is deleted.
    fn script_part(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.about;
        let hooks = &own.about["hookSettings"];
        let script = |kind: &str, title: &'static str, about: &'static str, hint: &str| {
            let text = written(&hooks["scripts"][kind]);
            let key = format!("hookSettings.scripts.{kind}");
            self.code_field(&key, title, about, (text, hint), 48.0)
        };
        let mut rows = vec![
            script(
                "setup",
                self.say("建好工作区之后", "After a Workspace Is Made"),
                self.say(
                    "例如装依赖。在新工作区的文件夹里运行",
                    "Such as installing packages. It runs in the new workspace",
                ),
                "pnpm install",
            ),
            script(
                "archive",
                self.say("删除工作区之前", "Before a Workspace Is Deleted"),
                self.say("例如停掉数据库", "Such as stopping a database"),
                "",
            ),
        ];
        let title = self.say("什么时候运行安装脚本", "Run the First Script");
        let chosen = hooks["setupRunPolicy"].as_str().unwrap_or("run-by-default");
        let choices = vec![
            ("run-by-default", self.say("每次都运行", "Always")),
            ("ask", self.say("每次问我", "Ask Me")),
            ("skip-by-default", self.say("不运行", "Never")),
        ];
        let when = self.choice(title, choices, chosen, |desk, chosen| {
            desk.change_project("hookSettings.setupRunPolicy", json!(chosen));
        });
        rows.push(self.settings_row(title, "", vec![when]));
        let title = self.say("Agent 等它跑完再开工", "Agents Wait Until It Is Done");
        let turn = switch(Switch {
            on: hooks["setupAgentStartupPolicy"] == "wait-for-setup",
            enabled: true,
            changed: Some(hears(|desk: &mut Self, on: bool| {
                let policy = if on {
                    "wait-for-setup"
                } else {
                    "start-immediately"
                };
                desk.change_project("hookSettings.setupAgentStartupPolicy", json!(policy));
            })),
        });
        rows.push(self.settings_row(title, "", vec![turn.name(title)]));
        if own.shared["scripts"].is_object() {
            let title = self.say(
                "仓库里的 gugugaga.yaml 也有脚本",
                "gugugaga.yaml in the Repository Has Scripts Too",
            );
            let has_own = !written(&hooks["scripts"]["setup"]).trim().is_empty();
            let usual = if has_own { "local-only" } else { "shared-only" };
            let chosen = hooks["commandSourcePolicy"].as_str().unwrap_or(usual);
            let choices = vec![
                ("shared-only", self.say("用它的", "Use Those")),
                ("local-only", self.say("用这里的", "Use These")),
                ("run-both", self.say("都运行", "Run Both")),
            ];
            let which = self.choice(title, choices, chosen, |desk, chosen| {
                desk.change_project("hookSettings.commandSourcePolicy", json!(chosen));
            });
            let shared = written(&own.shared["scripts"]["setup"]);
            rows.push(self.settings_row(title, &shared, vec![which]));
        }
        for it in &own.others {
            let (setup, archive) = (it["setup"].clone(), it["archive"].clone());
            let take = on(move |desk: &mut Self| {
                desk.change_project("hookSettings.scripts.setup", setup.clone());
                if archive.is_string() {
                    desk.change_project("hookSettings.scripts.archive", archive.clone());
                }
            });
            let title = format!(
                "{} {}",
                self.say("找到了", "Found one of"),
                written(&it["label"])
            );
            let take = button(theme, self.say("拿来用", "Use It"), Kind::Secondary, take);
            rows.push(self.settings_row(&title, &written(&it["setup"]), vec![take]));
        }
        self.settings_part(self.say("脚本", "Scripts"), rows)
    }
}
