//! What somebody sees who starts the app for the first time: a few choices, each of which is also in the
//! settings, and a first project.

use gugugaga_kit::element::*;
use gugugaga_kit::theme::{Rgba, Theme};
use serde_json::json;

use super::look::{own_palette, sample};
use super::table::{sheet, Page};
use super::written;
use crate::desk::agents::{name, sign};
use crate::desk::parts::*;
use crate::desk::Desk;

const WIDE: f64 = 780.0;
const SIDE: f64 = 28.0;
/// The space between cards.
const GAP: f64 = 10.0;
/// Room for what a page consists of, and for all around it. More can be scrolled.
const HIGH: f64 = 372.0;
const AROUND: f64 = 290.0;

/// The colours for terminals that are shown at first. All others are in the settings.
const DARK: [&str; 9] = [
    "Ghostty Default Style Dark",
    "Catppuccin Mocha",
    "Tokyo Night",
    "Dracula",
    "Rose Pine",
    "Gruvbox Dark",
    "One Dark",
    "Everforest Dark",
    "Nord",
];
const LIGHT: [&str; 6] = [
    "Builtin Tango Light",
    "Catppuccin Latte",
    "Tokyo Night Light",
    "Rose Pine Dawn",
    "GitHub Light",
    "Solarized Light",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Surface,
    Agents,
    Look,
    Notices,
    GitHub,
}

const STEPS: [Step; 5] = [
    Step::Surface,
    Step::Agents,
    Step::Look,
    Step::Notices,
    Step::GitHub,
];

pub struct Guide {
    at: Step,
    /// Whether the program for GitHub is there, and somebody is signed in to it. None until that is known.
    github: Option<(bool, bool)>,
}

impl Desk {
    pub(in crate::desk) fn has_guide(&self) -> bool {
        self.settings_view.guide.is_some()
    }

    /// Shows the guide to those who have seen nothing of the app yet.
    pub(in crate::desk) fn begin_guide(&mut self) {
        self.client.ask("onboarding:get", vec![], |desk, known| {
            if known.unwrap_or_default()["guide"] != "due" {
                return;
            }
            if desk.has_no_project() {
                desk.open_guide();
            } else {
                desk.end_guide();
            }
        });
    }

    pub(in crate::desk) fn open_guide(&mut self) {
        self.uncover();
        self.settings_view.guide = Some(Guide {
            at: Step::Surface,
            github: None,
        });
        self.load_looks();
        self.load_rights();
        self.look_for_agents();
        self.look_at_github();
    }

    fn look_at_github(&mut self) {
        if let Some(guide) = &mut self.settings_view.guide {
            guide.github = None;
        }
        self.client.ask("preflight:check", vec![], |desk, told| {
            let own = &told.unwrap_or_default()["gh"];
            if let Some(guide) = &mut desk.settings_view.guide {
                guide.github = Some((own["installed"] == true, own["authenticated"] == true));
            }
        });
    }

    fn end_guide(&mut self) {
        self.settings_view.guide = None;
        self.client
            .tell("onboarding:update", json!({ "guide": "done" }));
        self.want_keys();
    }

    /// Somebody does not want it now.
    pub(in crate::desk) fn leave_guide(&mut self) {
        self.end_guide();
        let said = self.say(
            "这些都能在设置里改。想再看引导，点设置的“通用”。",
            "All of this is in the settings, and so is this guide, under “General”.",
        );
        self.tell(said.into(), None);
    }

    /// The pages there are to see. Who is signed in to GitHub already has nothing to do there.
    fn guide_steps(&self) -> Vec<Step> {
        let guide = self.settings_view.guide.as_ref();
        let is_done =
            guide.is_some_and(|it| it.github == Some((true, true)) && it.at != Step::GitHub);
        let steps = STEPS.into_iter();
        steps
            .filter(|it| !(is_done && *it == Step::GitHub))
            .collect()
    }

    fn step_guide(&mut self, by: isize) {
        let steps = self.guide_steps();
        let Some(guide) = &mut self.settings_view.guide else {
            return;
        };
        let at = steps.iter().position(|it| *it == guide.at).unwrap_or(0);
        let next = at.saturating_add_signed(by);
        match steps.get(next) {
            Some(step) => guide.at = *step,
            None => {
                let is_first = self.has_no_project();
                self.end_guide();
                if is_first {
                    self.add_project();
                }
            }
        }
    }

    fn guide_width(&self) -> f64 {
        WIDE.min(self.size.width - 40.0)
    }

    /// The width of a card of which three fit side by side.
    fn third(&self) -> f64 {
        let edges = 2.0;
        ((self.guide_width() - 2.0 * SIDE - edges - 2.0 * GAP) / 3.0).floor()
    }

    fn has_no_project(&self) -> bool {
        self.projects.iter().all(|it| it.home)
    }

    pub(in crate::desk) fn go_on_in_guide(&mut self) {
        self.step_guide(1);
    }

    pub(in crate::desk) fn guide_layer(&self) -> Option<Element> {
        let theme = &self.theme;
        let guide = self.settings_view.guide.as_ref()?;
        let steps = self.guide_steps();
        let at = steps.iter().position(|it| *it == guide.at).unwrap_or(0);
        let (title, about) = self.guide_words(guide.at);
        let bars = steps.iter().enumerate().map(|(number, step)| {
            let color = if number <= at {
                theme.foreground
            } else {
                theme.foreground.alpha(0.16)
            };
            let step = *step;
            let bar = row([row([]).height(3.0).radius(1.5).background(color).grow()]);
            let bar = bar.width(34.0).height(14.0);
            bar.name(format!("step {}", number + 1))
                .on_click(on(move |desk| {
                    if let Some(guide) = &mut desk.settings_view.guide {
                        guide.at = step;
                    }
                }))
        });
        let language = self.say("语言", "Language");
        let languages = vec![
            ("system", self.say("跟随系统", "System")),
            ("zh", "中文"),
            ("en", "English"),
        ];
        let chosen = written(&self.settings["uiLanguage"]);
        let languages = self.choice(language, languages, &chosen, |desk, chosen| {
            desk.set_setting("uiLanguage", json!(chosen));
        });
        let mut head = vec![row(bars).gap(6.0).grow()];
        if at == 0 {
            head.push(languages);
        }
        let content = match guide.at {
            Step::Surface => self.surface_page(),
            Step::Agents => self.agents_page(),
            Step::Look => self.look_page(),
            Step::Notices => self.notices_page(),
            Step::GitHub => self.github_step(guide.github),
        };
        let is_last = at + 1 == steps.len();
        let done = self.say("完成", "Done");
        let forward = match (is_last, self.has_no_project()) {
            (true, true) => self.say("添加第一个项目…", "Add Your First Project…"),
            (true, false) => done,
            _ => self.say("继续", "Continue"),
        };
        let leave = if is_last {
            button(theme, done, Kind::Quiet, on(Self::end_guide))
        } else {
            let title = self.say("以后再说", "Not Now");
            button(theme, title, Kind::Quiet, on(Self::leave_guide))
        };
        let mut foot = vec![space()];
        if !is_last || self.has_no_project() {
            foot.insert(0, leave);
        }
        if at > 0 {
            let back = on(|desk: &mut Self| desk.step_guide(-1));
            foot.push(button(
                theme,
                self.say("上一步", "Back"),
                Kind::Secondary,
                back,
            ));
        }
        foot.push(button(
            theme,
            forward,
            Kind::Primary,
            on(Self::go_on_in_guide),
        ));
        let high = (self.size.height - AROUND).clamp(140.0, HIGH);
        let panel = column([
            row(head).height(28.0),
            column([
                words(title, 24.0, theme.foreground)
                    .semibold()
                    .name("guide title"),
                words(about, 13.5, theme.muted_foreground).lines(2),
            ])
            .gap(6.0)
            .pad(16.0, 0.0, 18.0, 0.0),
            scroll([column([content]).pad(1.0, 1.0, 1.0, 1.0)])
                .key(format!("guide {:?}", guide.at))
                .name("guide page")
                .up_to(high)
                .min_height(high),
            row(foot).gap(8.0).pad(16.0, 0.0, 0.0, 0.0),
        ])
        .name("guide")
        .width(self.guide_width())
        .pad(22.0, SIDE, 20.0, SIDE)
        .radius(14.0)
        .border(theme.border)
        .background(theme.popover)
        .shadow()
        .on_click(on(|_| {}));
        // A click beside it is no answer.
        let around = row([panel]).key("guide").justify(Align::Center);
        Some(around.background(theme.scrim).on_click(on(|_| {})))
    }

    fn guide_words(&self, step: Step) -> (&'static str, &'static str) {
        match step {
            Step::Surface => (
                self.say("你想怎么和 Agent 一起干活？", "How do you want to work with agents?"),
                self.say(
                    "新的 Agent 会这样打开。以后随时能改，单个 Agent 也能随时换过去。",
                    "New agents open this way. You can change it any time, and switch a single one over too.",
                ),
            ),
            Step::Agents => (
                self.say("你最常用哪个 Agent？", "Which agent do you use most?"),
                self.say(
                    "新建工作区时会启动它。其他的也都能用。",
                    "New workspaces start with it. All others are there as well.",
                ),
            ),
            Step::Look => (
                self.say("选一个顺眼的样子", "Make it look right"),
                self.say(
                    "更多主题和文件图标在设置的“插件”里。",
                    "More themes and file icons are among the plugins in the settings.",
                ),
            ),
            Step::Notices => (
                self.say("什么时候叫你？", "When should it call you?"),
                self.say(
                    "Agent 在后台干活时，做完了或需要你时可以发通知。",
                    "Agents work in the background and can tell you when they are done or need you.",
                ),
            ),
            Step::GitHub => (
                self.say("连上 GitHub", "Connect GitHub"),
                self.say(
                    "看和处理 issue、PR 都通过 GitHub 自己的命令行工具 gh，用你自己的账号。不用 GitHub 可以跳过。",
                    "Issues and pull requests go through gh, GitHub's own command line tool, with your own account. Skip it if you do not use GitHub.",
                ),
            ),
        }
    }

    // ---- the pages ----

    /// A large choice with a picture of what comes of it.
    fn guide_card(
        &self,
        shown: Element,
        (title, about): (&'static str, &'static str),
        chosen: bool,
        act: Handler<Click>,
    ) -> Element {
        let theme = &self.theme;
        let check = if chosen {
            icon("checkmark.circle.fill", 15.0, theme.foreground)
        } else {
            icon("circle", 15.0, theme.muted_foreground)
        };
        let edge = if chosen {
            theme.foreground.alpha(0.65)
        } else {
            theme.border
        };
        column([
            shown,
            line(theme.border),
            column([
                row([
                    words(title, 14.0, theme.foreground).semibold().grow(),
                    check,
                ]),
                words(about, 12.5, theme.muted_foreground).lines(3),
            ])
            .gap(5.0)
            .pad(12.0, 14.0, 14.0, 14.0),
        ])
        .name(title)
        .radius(11.0)
        .clip()
        .border(edge)
        .background(theme.card)
        .on_click(act)
    }

    fn surface_page(&self) -> Element {
        let theme = &self.theme;
        let is_chat = self.settings["agentDefaultSurface"] == "chat";
        let choose = |surface: &'static str| {
            on(move |desk: &mut Self| {
                desk.change_settings(json!({ "agentDefaultSurface": surface }));
            })
        };
        let chat = (
            self.say("聊天", "Chat"),
            self.say(
                "回答排好版，改动直接看差异。不支持聊天的 Agent 仍在终端里打开。",
                "Answers are laid out and changes shown as differences. Agents that cannot chat still open in a terminal.",
            ),
        );
        let terminal = (
            self.say("终端", "Terminal"),
            self.say(
                "每个 Agent 自己的命令行界面，原样不动。所有 Agent 都能用。",
                "Each agent's own command line, just as it comes. Works with every agent.",
            ),
        );
        let mut parts = vec![row([
            self.guide_card(chat_picture(self, theme), chat, is_chat, choose("chat"))
                .share(1.0),
            self.guide_card(terminal_picture(), terminal, !is_chat, choose("terminal"))
                .share(1.0),
        ])
        .stretch()
        .gap(14.0)];
        let can_chat = self.installed.iter().any(|it| self.chatting.contains(it));
        if is_chat && !can_chat && !self.installed.is_empty() {
            let said = self.say(
                "你装的 Agent 都还不能聊天，会在终端里打开。",
                "None of your agents can chat yet, so they open in a terminal.",
            );
            parts.push(words(said, 12.5, theme.warning));
        }
        column(parts).gap(12.0)
    }

    fn agents_page(&self) -> Element {
        let theme = &self.theme;
        let first = self.default_agent();
        let third = self.third();
        let cards = self.installed.iter().map(|kind| {
            let chosen = first.as_ref() == Some(kind);
            let own = kind.clone();
            let title = name(kind);
            let edge = if chosen {
                theme.foreground.alpha(0.65)
            } else {
                theme.border
            };
            let mut parts = vec![
                sign(theme, kind, 20.0),
                words(&title, 13.5, theme.foreground).medium().grow(),
            ];
            if chosen {
                parts.push(icon("checkmark.circle.fill", 14.0, theme.foreground));
            }
            row(parts)
                .name(format!("prefer {title}"))
                .gap(10.0)
                .width(third)
                .height(48.0)
                .pad_x(13.0)
                .radius(10.0)
                .border(edge)
                .background(theme.card)
                .hover(theme.accent.alpha(0.5))
                .on_click(on(move |desk: &mut Self| {
                    desk.change_settings(json!({ "defaultTuiAgent": own }));
                }))
        });
        let mut parts = vec![row(cards).wrap().gap(GAP)];
        if self.installed.is_empty() {
            if !self.agents_known || self.agents_looking {
                let looking = self.say("正在检测已安装的 Agent…", "Detecting installed agents…");
                parts = vec![
                    row([spinner(14.0), words(looking, 13.0, theme.muted_foreground)]).gap(8.0),
                ];
            } else {
                let said = self.say(
                    "这台电脑上还没有找到 Agent。装好 Claude Code、Codex 或别的之后，回来点“重新查找”；如果装在自定义路径，也可以点“手动指定路径…”。",
                    "No agent was found on this computer. Install Claude Code, Codex or another one and look again, or set a custom binary path manually.",
                );
                let again = button(
                    theme,
                    self.say("重新查找", "Look Again"),
                    Kind::Secondary,
                    on(Self::look_for_agents_again),
                );
                let manual = button(
                    theme,
                    self.say("手动指定路径…", "Set Path Manually…"),
                    Kind::Quiet,
                    on(|desk| {
                        desk.end_guide();
                        desk.open_settings(Page::Agents);
                    }),
                );
                parts = vec![
                    words(said, 13.0, theme.foreground).lines(3),
                    row([again, manual]).gap(8.0),
                ];
            }
        }
        let ways = self.say("它们能自己做什么", "What They May Do by Themselves");
        let about = self.say(
            "“完全访问”时运行命令、改文件都不再问你，适合你信任的项目",
            "With full access they run commands and change files without asking, which is for projects you trust",
        );
        let choice = self.permission_choice(ways, None);
        parts.push(self.settings_part("", vec![self.settings_row(ways, about, vec![choice])]));
        column(parts).gap(18.0)
    }

    fn look_page(&self) -> Element {
        let theme = &self.theme;
        let title = self.say("明暗", "Appearance");
        let modes = vec![
            ("system", self.say("跟随系统", "System")),
            ("light", self.say("浅色", "Light")),
            ("dark", self.say("深色", "Dark")),
        ];
        let chosen = written(&self.settings["theme"]);
        let modes = self.choice(title, modes, &chosen, |desk, mode| {
            desk.set_setting("theme", json!(mode));
        });
        let (key, usual, all) = if theme.dark {
            ("terminalThemeDark", DARK[0], DARK.as_slice())
        } else {
            ("terminalThemeLight", LIGHT[0], LIGHT.as_slice())
        };
        let chosen = self.settings[key].as_str().unwrap_or(usual);
        let third = self.third();
        let cards = all.iter().filter_map(|name| {
            let palette = own_palette(name)?;
            let edge = if *name == chosen {
                theme.foreground.alpha(0.65)
            } else {
                theme.border
            };
            let shown = name.replace("Ghostty Default Style ", "Ghostty ");
            let shown = shown.replace("Builtin ", "");
            let card = column([
                sample(&palette).full_width(),
                words(shown, 12.5, theme.foreground).pad(0.0, 2.0, 0.0, 2.0),
            ]);
            let card = card
                .name(*name)
                .gap(7.0)
                .width(third)
                .pad(8.0, 8.0, 8.0, 8.0);
            let choose = on(move |desk: &mut Self| desk.set_setting(key, json!(name)));
            let card = card.radius(10.0).border(edge).background(theme.card);
            Some(card.hover(theme.accent.alpha(0.5)).on_click(choose))
        });
        let colors = self.say("终端的配色", "Terminal Colours");
        column([
            self.settings_part("", vec![self.settings_row(title, "", vec![modes])]),
            words(colors, 13.0, theme.foreground).semibold(),
            row(cards).wrap().gap(GAP),
        ])
        .gap(14.0)
    }

    fn notices_page(&self) -> Element {
        let mut parts = self.notice_parts();
        for part in sheet(Page::Notices).parts {
            let rows = part.rows.iter().filter(|it| self.matters(it));
            parts.push(self.settings_part("", rows.map(|it| self.setting_row(it)).collect()));
        }
        column(parts).gap(14.0)
    }

    fn github_step(&self, known: Option<(bool, bool)>) -> Element {
        let theme = &self.theme;
        let again = on(Self::look_at_github);
        let again = button(
            theme,
            self.say("重新检查", "Check Again"),
            Kind::Quiet,
            again,
        );
        let (told, about, mut ways) = match known {
            None => (self.say("正在检查…", "Checking…"), "", vec![spinner(14.0)]),
            Some((false, _)) => {
                let copy = on(|_| gugugaga_kit::clipboard::write("brew install gh"));
                let copy = button(theme, self.say("复制命令", "Copy"), Kind::Secondary, copy);
                let about = self.say(
                    "用 Homebrew 装：brew install gh。没有 Homebrew 就从 cli.github.com 下载",
                    "Install it with Homebrew: brew install gh. Without Homebrew, get it from cli.github.com",
                );
                (
                    self.say("还没有装 gh", "gh is not installed"),
                    about,
                    vec![copy],
                )
            }
            Some((true, false)) => {
                let sign_in = on(|desk: &mut Self| {
                    desk.end_guide();
                    desk.sign_in_somewhere();
                });
                let title = self.say("现在登录", "Sign In Now");
                let about = self.say(
                    "会打开一个终端，按提示操作。引导到此结束",
                    "A terminal opens and tells you what to do. This is the end of the guide",
                );
                let sign_in = button(theme, title, Kind::Secondary, sign_in);
                (
                    self.say("还没有登录", "Nobody is signed in"),
                    about,
                    vec![sign_in],
                )
            }
            Some((true, true)) => (self.say("已经连上", "Connected"), "", vec![]),
        };
        if known.is_some_and(|it| it != (true, true)) {
            ways.push(again);
        }
        let uses = [
            self.say(
                "从 issue 或 PR 直接开一个工作区",
                "Begin a workspace with an issue or a pull request",
            ),
            self.say(
                "在每个工作区旁边看 PR、检查和评审",
                "See pull requests, checks and reviews beside each workspace",
            ),
            self.say(
                "写评论、合并、处理评审意见",
                "Comment, merge, and work through reviews",
            ),
        ];
        let uses = uses.into_iter().map(|it| {
            row([
                icon("checkmark", 11.0, theme.success),
                words(it, 13.0, theme.foreground),
            ])
            .gap(9.0)
        });
        column([
            self.settings_part("", vec![self.settings_row(told, about, ways)]),
            column(uses).gap(8.0).pad(2.0, 2.0, 0.0, 2.0),
        ])
        .gap(16.0)
    }

    /// Signing in takes a terminal, and that a workspace.
    fn sign_in_somewhere(&mut self) {
        if self.workspace.is_none() {
            let first = self
                .spaces
                .values()
                .flatten()
                .next()
                .map(|it| it.id.clone());
            if let Some(first) = first {
                self.enter_workspace(&first);
            }
        }
    }

    pub(super) fn guide_part(&self) -> Element {
        let title = self.say("新手引导", "Welcome Guide");
        let about = self.say(
            "默认 Agent、外观、通知和 GitHub，一步一步选",
            "Your agent, colours, notifications and GitHub, step by step",
        );
        let open = on(|desk: &mut Self| {
            desk.leave_settings();
            desk.open_guide();
        });
        let open = button(&self.theme, self.say("打开", "Open"), Kind::Secondary, open);
        let row = self.settings_row(title, about, vec![open.name("open guide")]);
        self.settings_part("", vec![row])
    }
}

/// A chat, as small as it gets.
fn chat_picture(desk: &Desk, theme: &Theme) -> Element {
    let said = desk.say("给登录加上重试", "Add a retry to the login");
    let done = desk.say(
        "改好了，失败后最多重试 3 次。",
        "Done. It tries up to 3 times now.",
    );
    let own = row([words(said, 11.0, theme.foreground)])
        .pad(5.0, 10.0, 5.0, 10.0)
        .radius(9.0)
        .background(theme.secondary);
    let code = |sign: &str, text: &str, color: Rgba| {
        row([
            words(sign, 10.5, color).mono().width(10.0),
            words(text, 10.5, theme.foreground).mono(),
        ])
        .pad(2.0, 8.0, 2.0, 8.0)
        .background(color.alpha(0.13))
    };
    column([
        row([space(), own]),
        row([
            icon("pencil", 10.0, theme.muted_foreground),
            words("login.ts", 11.0, theme.foreground),
            words("+1", 11.0, theme.git_added),
            words("−1", 11.0, theme.git_deleted),
        ])
        .gap(5.0),
        column([
            code("-", "await signIn(user)", theme.git_deleted),
            code("+", "await retry(() => signIn(user))", theme.git_added),
        ])
        .radius(6.0)
        .clip()
        .border(theme.border),
        words(done, 11.0, theme.foreground),
    ])
    .gap(8.0)
    .height(150.0)
    .pad(13.0, 14.0, 13.0, 14.0)
    .background(theme.background)
}

/// A terminal is dark, whatever the app around it looks like.
fn terminal_picture() -> Element {
    let theme = Theme::dark();
    let text = |sign: &str, color: Rgba, text: &str| {
        row([
            words(sign, 10.5, color).mono().width(12.0),
            words(text, 10.5, theme.foreground.alpha(0.85)).mono(),
        ])
    };
    column([
        text("❯", theme.success, "claude"),
        text(">", theme.muted_foreground, "add a retry to the login"),
        text("●", theme.success, "Update(src/login.ts)"),
        text("-", theme.git_deleted, "  await signIn(user)"),
        text("+", theme.git_added, "  await retry(() => signIn(user))"),
        text("●", theme.success, "Done. Up to 3 attempts."),
    ])
    .gap(5.0)
    .height(150.0)
    .pad(13.0, 14.0, 13.0, 14.0)
    .background(theme.background)
}
