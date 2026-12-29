//! What plugins are called and do in the user's language, and what went wrong with one.

use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

use super::super::{table::Said, written};
use crate::desk::Desk;

/// The Chinese for the names and descriptions of our own plugins.
fn names() -> &'static HashMap<String, String> {
    static NAMES: OnceLock<HashMap<String, String>> = OnceLock::new();
    NAMES.get_or_init(|| serde_json::from_str(include_str!("names.json")).unwrap_or_default())
}

/// What the backend says, and what that means to somebody who wants a plugin.
const TROUBLE: &[(&str, Said)] = &[
    (
        "must use HTTPS or SSH",
        (
            "地址要以 https:// 开头，或者是 SSH 地址",
            "The address has to begin with https://, or be one for SSH",
        ),
    ),
    (
        "not match",
        (
            "下载的内容和目录写的不一样，没有安装",
            "The download is not what the list says, so nothing was installed",
        ),
    ),
    (
        "changed after preview",
        (
            "目录刚刚变了，刷新后再试",
            "The list has just changed. Refresh it and try again",
        ),
    ),
    (
        "is not listed by",
        (
            "目录里没有它了，刷新后再看",
            "The list does not have it any more. Refresh and look again",
        ),
    ),
    (
        "no longer there",
        (
            "它来自的目录已经移除了",
            "The list it came from was removed",
        ),
    ),
    (
        "missing gugugaga-plugin.json",
        (
            "没有找到 gugugaga-plugin.json，要选插件最外层的文件夹",
            "There is no gugugaga-plugin.json. Choose the plugin’s outermost folder",
        ),
    ),
    (
        "invalid manifest",
        (
            "它的 gugugaga-plugin.json 写错了，要请作者改",
            "Its gugugaga-plugin.json is wrong, which its author has to mend",
        ),
    ),
    (
        "requires GuguGaga",
        ("它要更新的 咕咕嘎嘎 才能用", "It needs a newer GuguGaga"),
    ),
    (
        "symlink",
        (
            "里面有不安全的路径或链接，没有安装",
            "It has unsafe paths or links, so it was not installed",
        ),
    ),
    (
        "submodules",
        (
            "里面有不安全的路径或链接，没有安装",
            "It has unsafe paths or links, so it was not installed",
        ),
    ),
    (
        "unsafe plugin path",
        (
            "里面有不安全的路径或链接，没有安装",
            "It has unsafe paths or links, so it was not installed",
        ),
    ),
    (
        "exceeds",
        (
            "它太大了，最多 2000 个文件、50 MB",
            "It is too large. 2000 files and 50 MB are the most",
        ),
    ),
    (
        "more than a plugin may hold",
        (
            "它太大了，最多 2000 个文件、50 MB",
            "It is too large. 2000 files and 50 MB are the most",
        ),
    ),
    (
        "too many",
        (
            "它太大了，最多 2000 个文件、50 MB",
            "It is too large. 2000 files and 50 MB are the most",
        ),
    ),
    (
        "changed after it was reviewed",
        (
            "仓库刚刚变了，再试一次",
            "The repository has just changed. Try again",
        ),
    ),
    (
        "is a reserved name",
        (
            "它用了只留给咕咕嘎嘎自带插件的名字",
            "It has a name that only our own plugins may carry",
        ),
    ),
    (
        "runs code",
        (
            "它要运行代码。咕咕嘎嘎只用插件里的主题、图标和语法",
            "It runs code. Only themes, icons and syntaxes of plugins are used here",
        ),
    ),
    (
        "ref-not-found",
        (
            "仓库里没有这个标签或分支",
            "The repository has no such tag or branch",
        ),
    ),
    (
        "git_missing",
        (
            "这台电脑上没有 Git，装好以后重启咕咕嘎嘎再试",
            "Git is not on this computer. Install it, then start again",
        ),
    ),
    (
        "Could not resolve host",
        (
            "连不上网络，或者地址不对",
            "There is no connection, or the address is wrong",
        ),
    ),
    (
        "Repository not found",
        (
            "没有这个仓库，或者你的 Git 账号看不到它",
            "There is no such repository, or your Git account cannot see it",
        ),
    ),
    (
        "could not read Username",
        (
            "没有这个仓库，或者你的 Git 账号看不到它",
            "There is no such repository, or your Git account cannot see it",
        ),
    ),
    (
        "Permission denied",
        (
            "你的 Git 账号看不到这个仓库",
            "Your Git account cannot see this repository",
        ),
    ),
    (
        "unable to access",
        (
            "读不到这个仓库，检查一下地址和网络",
            "This repository cannot be read. Check the address and the network",
        ),
    ),
];

impl Desk {
    /// What a plugin of ours is called that is offered for a file.
    pub(in crate::desk) fn name_of_offer(&self, name: &str) -> String {
        let known = names().get(name).filter(|_| self.chinese);
        known.cloned().unwrap_or_else(|| name.to_owned())
    }

    /// The name or the description of a plugin. Only our own are translated.
    pub(super) fn plugin_text(&self, plugin: &Value, field: &str) -> String {
        let text = written(&plugin[field]);
        if self.chinese && plugin["official"] == true {
            if let Some(known) = names().get(&text) {
                return known.clone();
            }
        }
        text
    }

    /// Says what went wrong in words that help. What nobody foresaw is told as it came.
    pub(super) fn plugin_trouble(&self, error: &str) -> String {
        let known = TROUBLE.iter().find(|it| error.contains(it.0));
        known.map_or_else(|| error.to_owned(), |it| self.say(it.1 .0, it.1 .1).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_a_chinese_name_for_ours() {
        assert_eq!(names()["Dusk & Ember"], "暮色与余烬");
        assert!(names().len() > 70);
        assert!(names().values().all(|it| !it.trim().is_empty()));
    }
}
