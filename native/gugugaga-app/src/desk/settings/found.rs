//! Everything in the settings by its name, for their own search and for the palette, and the way there.

use gugugaga_kit::element::*;
use std::time::Duration;

use super::table::{Page, Said, Setting, SHEETS};
use crate::desk::parts::*;
use crate::desk::Desk;

/// How long a row stands out that somebody was brought to.
const LIT: Duration = Duration::from_millis(2200);

/// What is on the pages without being in the table, and more words to find it by.
const OTHERS: &[(Page, Said, &str)] = &[
    (
        Page::General,
        ("工作区的“打开方式”", "“Open With” of Workspaces"),
        "vscode cursor 编辑器 editor 程序 program",
    ),
    (
        Page::General,
        ("命令行", "Command Line"),
        "gugugaga cli 命令 command 安装 install",
    ),
    (
        Page::Look,
        ("界面大小", "Interface Size"),
        "缩放 zoom 放大 缩小 字号 larger smaller",
    ),
    (
        Page::Look,
        ("浅色时的主题", "Theme When Light"),
        "颜色 配色 color",
    ),
    (
        Page::Look,
        ("深色时的主题", "Theme When Dark"),
        "颜色 配色 color",
    ),
    (Page::Look, ("文件图标", "File Icons"), "icon theme 主题"),
    (
        Page::Look,
        ("显示状态栏", "Show the Status Bar"),
        "底部 额度 端口",
    ),
    (
        Page::Look,
        ("显示哪些内容", "What It Shows"),
        "状态栏 status bar",
    ),
    (
        Page::Agents,
        ("默认智能体", "Default Agent"),
        "claude codex antigravity 智能体 agent",
    ),
    (
        Page::Agents,
        ("自动更新", "Auto Update"),
        "智能体 升级 upgrade agent",
    ),
    (
        Page::Agents,
        ("模型被替换时中断本轮", "Abort Turn on Model Substitution"),
        "模型 替换 中断 mismatch abort",
    ),
    (
        Page::Agents,
        ("默认权限", "Default Permissions"),
        "权限 permission 批准 approve 自动 auto bypass",
    ),
    (
        Page::Models,
        ("+ 添加接口", "+ Add Provider"),
        "模型 接口 openai anthropic api key base url 扫描 校验 智谱 glm",
    ),
    (
        Page::Terminal,
        ("浅色时的配色", "Colours When Light"),
        "主题 theme color",
    ),
    (
        Page::Terminal,
        ("深色时的配色", "Colours When Dark"),
        "主题 theme color",
    ),
    (
        Page::Terminal,
        ("正在运行的终端", "Running Terminals"),
        "会话 session 结束 kill",
    ),
    (
        Page::Chat,
        ("重置聊天外观", "Reset Chat Appearance"),
        "字号 行高 默认",
    ),
    (
        Page::Chat,
        ("清除搜索数据", "Clear Search Data"),
        "历史 history 缓存 cache",
    ),
    (
        Page::Git,
        ("由谁来写", "Written By"),
        "ai 提交说明 commit message 标题 pr",
    ),
    (
        Page::Cleanup,
        ("已经合并的", "Merged"),
        "清理 删除 工作区 cleanup",
    ),
    (
        Page::Cleanup,
        ("没有改动的", "Without Changes"),
        "清理 删除 工作区 cleanup",
    ),
    (
        Page::Cleanup,
        ("很久没用的", "Not Used for Long"),
        "清理 删除 工作区 cleanup",
    ),
    (
        Page::Cleanup,
        ("自己挑要删的", "Pick Them Yourself"),
        "检查工作区 清理 删除 review workspaces cleanup",
    ),
    (
        Page::Cleanup,
        ("磁盘空间", "Disk Space"),
        "大小 size 工作区",
    ),
    (
        Page::Plugins,
        ("自动更新", "Update Automatically"),
        "插件 plugin update",
    ),
];

/// One of them, wherever it comes from.
pub struct Hit {
    pub page: Page,
    pub symbol: &'static str,
    /// What its page is called.
    pub within: Said,
    /// None for the page itself.
    pub title: Option<Said>,
    pub words: String,
}

/// All there is, without what only matters when something else is set another way.
pub fn all(matters: impl Fn(&Setting) -> bool) -> Vec<Hit> {
    let mut hits = Vec::new();
    for sheet in SHEETS {
        let hit = |title: Option<Said>, words: String| Hit {
            page: sheet.page,
            symbol: sheet.symbol,
            within: sheet.title,
            title,
            words,
        };
        let both = |it: Said| format!("{} {}", it.0, it.1);
        hits.push(hit(None, format!("{} {}", both(sheet.title), sheet.words)));
        for setting in sheet.parts.iter().flat_map(|it| it.rows) {
            if matters(setting) {
                let words = format!("{} {}", both(setting.title), both(setting.about));
                hits.push(hit(Some(setting.title), words));
            }
        }
        for (_, title, words) in OTHERS.iter().filter(|it| it.0 == sheet.page) {
            hits.push(hit(Some(*title), format!("{} {words}", both(*title))));
        }
    }
    hits
}

impl Desk {
    /// Opens a page of the settings with one of its rows in sight.
    pub(in crate::desk) fn show_setting(&mut self, page: Page, title: Option<Said>) {
        self.open_settings(page);
        self.settings_view.landing = title;
        if title.is_some() {
            self.later(LIT, move |desk| {
                if desk.settings_view.landing == title {
                    desk.settings_view.landing = None;
                }
            });
        }
    }

    /// Whether this is what the user was brought to. Some titles say a number after their name.
    pub(super) fn is_landing(&self, title: &str) -> bool {
        let title = title.split("  ").next().unwrap_or_default();
        let landing = self.settings_view.landing;
        landing.is_some_and(|it| title == it.0 || title == it.1)
    }

    /// What is not in the table and fits what is looked for, as rows that lead there.
    pub(super) fn other_rows(&self, page: Page, fits: impl Fn(&str) -> bool) -> Vec<Element> {
        let of_page = OTHERS.iter().filter(|it| it.0 == page);
        let of_page = of_page.filter(|(_, title, words)| {
            fits(&format!("{} {} {words}", title.0, title.1).to_lowercase())
        });
        let rows = of_page.map(|(page, title, _)| {
            let (page, title) = (*page, *title);
            let more = icon("chevron.right", 11.0, self.theme.muted_foreground);
            let name = self.say(title.0, title.1);
            self.settings_row(name, "", vec![more])
                .name(format!("go to {name}"))
                .hover(self.theme.accent.alpha(0.4))
                .on_click(on(move |desk| desk.show_setting(page, Some(title))))
        });
        rows.collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name that was changed on its page would lead nowhere.
    #[test]
    fn others_are_on_their_pages() {
        let source = |page: Page| match page {
            Page::General => include_str!("general.rs").to_owned(),
            Page::Look => [
                include_str!("look.rs"),
                include_str!("../zoom.rs"),
                include_str!("../statusbar.rs"),
            ]
            .concat(),
            Page::Agents => include_str!("agents.rs").to_owned(),
            Page::Models => include_str!("models.rs").to_owned(),
            Page::Terminal => [include_str!("look.rs"), include_str!("general.rs")].concat(),
            Page::Chat => include_str!("mod.rs").to_owned(),
            Page::Git => [include_str!("agents.rs"), include_str!("mod.rs")].concat(),
            Page::Cleanup => include_str!("cleanup.rs").to_owned(),
            Page::Plugins => include_str!("plugins/mod.rs").to_owned(),
            other => panic!("{other:?}"),
        };
        for (page, title, _) in OTHERS {
            let source = source(*page);
            for name in [title.0, title.1] {
                assert!(source.contains(&format!("\"{name}\"")), "{page:?}: {name}");
            }
        }
        let hits = all(|_| true);
        let pages = hits.iter().filter(|it| it.title.is_none()).count();
        assert_eq!(pages, SHEETS.len());
        assert!(hits.len() > pages + OTHERS.len());
    }
}
