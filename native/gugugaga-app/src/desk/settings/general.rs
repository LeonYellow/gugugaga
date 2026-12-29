//! What the settings say about this computer: other programs, our own command, permissions, and the
//! terminals that run.

use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use serde_json::{json, Value};

use super::written;
use crate::desk::parts::*;
use crate::desk::Desk;

#[derive(Default)]
pub struct GeneralState {
    /// Whether our command can be used in any terminal.
    command: Value,
    changing: bool,
    /// What macOS lets the app do, by name.
    rights: Vec<(String, String)>,
    notices: String,
    terminals: Vec<Value>,
}

/// Programs a workspace can be opened in, with the commands that do it.
const PROGRAMS: [(&str, &str); 7] = [
    ("VS Code", "code"),
    ("Cursor", "cursor"),
    ("Zed", "zed"),
    ("Xcode", "xed"),
    ("Sublime Text", "subl"),
    ("WebStorm", "webstorm"),
    ("IntelliJ IDEA", "idea"),
];

impl Desk {
    pub(super) fn load_general(&mut self) {
        self.client
            .ask("cli:getInstallStatus", vec![], |desk, told| {
                desk.settings_view.general.command = told.unwrap_or_default();
            });
    }

    pub(super) fn load_rights(&mut self) {
        let status = "notifications:getPermissionStatus";
        self.client.ask(status, vec![], |desk, told| {
            let told = told.unwrap_or_default();
            desk.settings_view.general.notices = written(&told["authorizationStatus"]);
        });
        let status = "developerPermissions:getStatus";
        self.client.ask(status, vec![], |desk, told| {
            let told = told.unwrap_or_default();
            let all = told.as_array().into_iter().flatten();
            let all = all.map(|it| (written(&it["id"]), written(&it["status"])));
            desk.settings_view.general.rights = all.collect();
        });
    }

    pub(super) fn load_terminals(&mut self) {
        let list = "pty:management:listSessions";
        self.client.ask(list, vec![], |desk, told| {
            let told = told.unwrap_or_default();
            let all = told["sessions"].as_array().cloned();
            desk.settings_view.general.terminals = all.unwrap_or_default();
        });
    }

    /// The programs workspaces can be opened in: their names and commands.
    pub(in crate::desk) fn programs(&self) -> Vec<(String, String)> {
        let all = self.settings["openInApplications"].as_array();
        let all = all.into_iter().flatten();
        all.map(|it| (written(&it["label"]), written(&it["command"])))
            .filter(|it| !it.1.is_empty())
            .collect()
    }

    fn save_programs(&mut self, all: &[(String, String)]) {
        let all = all.iter();
        let all: Vec<Value> = all
            .map(|(name, command)| json!({ "id": command, "label": name, "command": command }))
            .collect();
        self.change_settings(json!({ "openInApplications": all }));
    }

    fn add_program(&mut self, name: &str, command: &str) {
        let mut all = self.programs();
        all.retain(|it| it.1 != command);
        all.push((name.to_owned(), command.to_owned()));
        self.save_programs(&all);
    }

    fn add_other_program(&mut self) {
        let mut dialog = Dialog::new(
            self.say("用别的程序打开工作区", "Open Workspaces in Another Program"),
            self.say("添加", "Add"),
            |desk, command| {
                let command = command.trim();
                let program = command.split_whitespace().next().unwrap_or_default();
                let name = program.rsplit('/').next().unwrap_or(program).to_owned();
                desk.add_program(&name, command);
                desk.close_dialog();
            },
        );
        dialog.detail = self
            .say(
                "写它的命令，工作区的文件夹会加在后面。",
                "Give its command. The folder of the workspace goes after it.",
            )
            .into();
        dialog.field = Some((self.say("命令", "Command").into(), String::new()));
        dialog.required = true;
        self.open_dialog(dialog);
    }

    pub(super) fn general_parts(&self) -> Vec<Element> {
        vec![
            self.program_part(),
            self.command_part(),
            self.guide_part(),
            self.about_part(),
        ]
    }

    fn program_part(&self) -> Element {
        let theme = &self.theme;
        let mut rows: Vec<Element> = self
            .programs()
            .into_iter()
            .map(|(name, command)| {
                let gone = command.clone();
                let hint = format!("{} {name}", self.say("去掉", "Remove"));
                let remove = on(move |desk: &mut Self| {
                    let mut all = desk.programs();
                    all.retain(|it| it.1 != gone);
                    desk.save_programs(&all);
                });
                self.settings_row(
                    &name,
                    &command,
                    vec![symbol(theme, "minus.circle", &hint, remove)],
                )
            })
            .collect();
        let items = menu(|desk| {
            let known = desk.programs();
            let others = PROGRAMS
                .iter()
                .filter(|it| !known.iter().any(|own| own.1 == it.1));
            let mut items: Vec<Item> = others
                .map(|(name, command)| {
                    let add = item(*name, move |desk| desk.add_program(name, command));
                    add.into()
                })
                .collect();
            let other = item(
                desk.say("别的程序…", "Another Program…"),
                Self::add_other_program,
            );
            items.extend([Item::Line, other.into()]);
            items
        });
        let title = self.say("添加程序", "Add a Program");
        let add = row([
            icon("plus", 12.0, theme.muted_foreground),
            words(title, 13.0, theme.muted_foreground),
        ]);
        let add = add.name(title).gap(7.0).height(38.0).pad_x(14.0);
        rows.push(add.hover(theme.accent.alpha(0.4)).opens(items));
        let title = self.say("工作区的“打开方式”", "“Open With” of Workspaces");
        self.settings_part(title, rows)
    }

    fn command_part(&self) -> Element {
        let theme = &self.theme;
        let own = &self.settings_view.general;
        let state = own.command["state"].as_str().unwrap_or_default();
        let is_there = state == "installed";
        let about = match state {
            "installed" => self.say(
                "在任何终端里都能用 gugugaga 命令",
                "The gugugaga command works in every terminal",
            ),
            "stale" => self.say(
                "/usr/local/bin/gugugaga 指向别处，重新安装就好",
                "/usr/local/bin/gugugaga leads elsewhere. Install it again",
            ),
            "conflict" => self.say(
                "/usr/local/bin/gugugaga 是别的程序，先把它挪走",
                "Another program is at /usr/local/bin/gugugaga. Move it away first",
            ),
            _ => self.say(
                "咕咕嘎嘎自己的终端里已经能用；装上后在别的终端里也能用",
                "It works in the terminals of this app. Install it to use it in others",
            ),
        };
        let title = if is_there {
            self.say("卸载", "Remove")
        } else {
            self.say("安装", "Install")
        };
        let change = on(move |desk| {
            desk.settings_view.general.changing = true;
            let channel = if is_there {
                "cli:remove"
            } else {
                "cli:install"
            };
            desk.client.ask(channel, vec![], |desk, told| {
                desk.settings_view.general.changing = false;
                match told {
                    Ok(told) => desk.settings_view.general.command = told,
                    Err(error) => desk.complain(error),
                }
            });
        });
        let mut controls = Vec::new();
        if own.changing {
            controls.push(spinner(14.0));
        } else if state != "conflict" {
            controls.push(button(theme, title, Kind::Secondary, change));
        }
        let row = self.settings_row("gugugaga", about, controls);
        self.settings_part(self.say("命令行", "Command Line"), vec![row])
    }

    fn about_part(&self) -> Element {
        let row = self.settings_row(
            self.say("咕咕嘎嘎", "GuguGaga"),
            crate::backend::VERSION,
            vec![],
        );
        self.settings_part(self.say("版本", "Version"), vec![row])
    }

    // ---- terminals ----

    pub(super) fn terminal_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let all = &self.settings_view.general.terminals;
        let mut rows: Vec<Element> = all
            .iter()
            .map(|it| {
                let (id, folder) = (written(&it["sessionId"]), written(&it["cwd"]));
                let pane = it["paneKey"].as_str().unwrap_or_default().to_owned();
                let agent = self.agents.get(&pane).map(|it| it.title());
                let name = folder.rsplit('/').next().unwrap_or(&folder).to_owned();
                let title = agent.unwrap_or(name);
                let stop = on(move |desk: &mut Self| {
                    let request = json!({ "sessionId": id });
                    desk.client
                        .ask("pty:management:killOne", vec![request], |desk, _| {
                            desk.load_terminals();
                        });
                });
                let stop = button(theme, self.say("结束", "End"), Kind::Quiet, stop);
                self.settings_row(&title, &folder, vec![stop])
            })
            .collect();
        if rows.is_empty() {
            let none = self.say("现在没有", "None at the moment");
            rows.push(self.settings_row(none, "", vec![]));
        } else {
            let all = button(
                theme,
                self.say("全部结束…", "End All…"),
                Kind::Quiet,
                on(Self::end_all_terminals),
            );
            let about = self.say("有终端卡住时用", "For when they hang");
            rows.push(self.settings_row("", about, vec![all]));
        }
        vec![self.settings_part(self.say("正在运行的终端", "Running Terminals"), rows)]
    }

    fn end_all_terminals(&mut self) {
        let mut dialog = Dialog::new(
            self.say("结束所有终端？", "End All Terminals?"),
            self.say("全部结束", "End All"),
            |desk, _| {
                desk.close_dialog();
                let end = "pty:management:killAll";
                desk.client
                    .ask(end, vec![], |desk, _| desk.load_terminals());
            },
        );
        dialog.detail = self
            .say(
                "里面的命令和 Agent 都会停下，所有工作区都算。",
                "Commands and agents in them stop, in all workspaces.",
            )
            .into();
        dialog.destructive = true;
        self.open_dialog(dialog);
    }

    // ---- permissions ----

    pub(super) fn notice_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let status = self.settings_view.general.notices.as_str();
        let (told, color) = match status {
            "granted" | "authorized" | "provisional" => (
                self.say(
                    "系统允许咕咕嘎嘎发通知",
                    "The system lets this app notify you",
                ),
                theme.success,
            ),
            "denied" => (
                self.say(
                    "系统不允许咕咕嘎嘎发通知",
                    "The system keeps notifications from you",
                ),
                theme.destructive,
            ),
            "unsupported" => (
                self.say(
                    "只有打包后的应用才能发通知",
                    "Only the packaged app can send notifications",
                ),
                theme.warning,
            ),
            _ => (
                self.say(
                    "第一次发通知时系统会问你",
                    "The system asks you the first time",
                ),
                theme.muted_foreground,
            ),
        };
        let test = on(|desk| {
            let request = json!({ "source": "test" });
            desk.client
                .ask("notifications:dispatch", vec![request], |desk, told| {
                    let told = told.unwrap_or_default();
                    if told["delivered"] == true {
                        return;
                    }
                    let said = desk.say("没有发出去", "It was not sent");
                    desk.complain(format!("{said}: {}", written(&told["reason"])));
                });
        });
        let settings = on(|desk| {
            let open = "notifications:openSystemSettings";
            desk.client.tell(open, Value::Null);
        });
        let row = self.settings_row(
            told,
            "",
            vec![
                icon("circle.fill", 7.0, color),
                button(
                    theme,
                    self.say("发一条试试", "Send One"),
                    Kind::Secondary,
                    test,
                ),
                button(
                    theme,
                    self.say("系统设置…", "System Settings…"),
                    Kind::Quiet,
                    settings,
                ),
            ],
        );
        vec![self.settings_part("", vec![row])]
    }

    pub(super) fn rights_parts(&self) -> Vec<Element> {
        let theme = &self.theme;
        let known = |id: &str| match id {
            "full-disk-access" => (
                ("完全磁盘访问", "Full Disk Access"),
                (
                    "Agent 读写其他应用的数据时不再逐个询问",
                    "Agents are not asked about for each app whose data they touch",
                ),
            ),
            "screen" => (
                ("屏幕录制", "Screen Recording"),
                (
                    "截图和检查界面的工具",
                    "Tools that take pictures of the screen",
                ),
            ),
            "accessibility" => (
                ("辅助功能", "Accessibility"),
                (
                    "替你按键、移动窗口的工具",
                    "Tools that press keys and move windows",
                ),
            ),
            "automation" => (
                ("自动化", "Automation"),
                ("用脚本控制其他应用", "Scripts that control other apps"),
            ),
            "microphone" => (
                ("麦克风", "Microphone"),
                ("录音和听写的工具", "Tools that record or take dictation"),
            ),
            "camera" => (
                ("相机", "Camera"),
                ("用到摄像头的程序", "Programs that use the camera"),
            ),
            "local-network" => (
                ("本地网络", "Local Network"),
                (
                    "连接局域网里的设备和服务",
                    "Devices and services in your network",
                ),
            ),
            _ => (("", ""), ("", "")),
        };
        let rows = self
            .settings_view
            .general
            .rights
            .iter()
            .filter_map(|(id, status)| {
                let (title, about) = known(id);
                if title.0.is_empty() {
                    return None;
                }
                let (told, color) = match status.as_str() {
                    "granted" => (self.say("已允许", "Allowed"), theme.success),
                    "denied" | "restricted" => {
                        (self.say("没有允许", "Not Allowed"), theme.destructive)
                    }
                    "not-determined" => (
                        self.say("还没有允许", "Not Allowed Yet"),
                        theme.muted_foreground,
                    ),
                    _ => (self.say("系统不告诉", "Not Known"), theme.muted_foreground),
                };
                let own = id.clone();
                let open = on(move |desk: &mut Self| {
                    desk.client
                        .tell("developerPermissions:openSettings", json!(own));
                });
                Some(self.settings_row(
                    self.say(title.0, title.1),
                    self.say(about.0, about.1),
                    vec![
                        words(told, 12.0, color),
                        button(theme, self.say("打开…", "Open…"), Kind::Secondary, open),
                    ],
                ))
            });
        let rows: Vec<Element> = rows.collect();
        let about = self.say(
            "终端里的程序和 Agent 用的是咕咕嘎嘎的权限，所以在这里给。改过之后要重新打开咕咕嘎嘎。",
            "Programs and agents in terminals act with the permissions of this app. Open it again after a change.",
        );
        let again = button(
            theme,
            self.say("重新检查", "Check Again"),
            Kind::Secondary,
            on(Self::load_rights),
        );
        vec![
            words(about, 12.5, theme.muted_foreground).lines(3),
            self.settings_part("", rows),
            row([again]),
        ]
    }
}
