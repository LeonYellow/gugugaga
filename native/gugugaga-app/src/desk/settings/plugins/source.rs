//! Installing from a repository or a folder that no list has. The address can be given the way people
//! copy it, and what will be installed is told before anything is.

use serde_json::{json, Value};

use super::super::{table::Said, written};
use super::Place;
use crate::desk::parts::*;
use crate::desk::Desk;

/// Where a plugin is, and at which tag, branch or commit.
#[derive(Debug, PartialEq, Eq)]
struct Address {
    url: String,
    at: String,
}

const EMPTY: Said = ("先写仓库的地址", "Give the address of a repository");
const SECRET: Said = (
    "地址里不要写用户名或令牌，会用你自己的 Git 登录",
    "Leave names and tokens out of the address. Your own Git signs in",
);
const AT: Said = (
    "# 后面不是标签、分支或提交的名字",
    "What follows # is no name of a tag, a branch or a commit",
);
const SHAPE: Said = (
    "写仓库的地址，例如 https://github.com/owner/repo，或者 owner/repo",
    "Give a repository, such as https://github.com/owner/repo or owner/repo",
);

/// Whether git takes this for the name of a tag, a branch or a commit.
fn is_name(at: &str) -> bool {
    let odd = |it: char| it.is_control() || it.is_whitespace() || "~^:?*[\\".contains(it);
    at.len() <= 255
        && !at.starts_with(['-', '/', '.'])
        && !at.ends_with(['/', '.'])
        && !at.contains("..")
        && !at.contains("//")
        && !at.contains("@{")
        && !at.chars().any(odd)
}

fn decoded(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text.as_bytes();
    while let Some((first, after)) = rest.split_first() {
        let code = after.get(..2).filter(|_| *first == b'%');
        let code = code.and_then(|it| std::str::from_utf8(it).ok());
        if let Some(byte) = code.and_then(|it| u8::from_str_radix(it, 16).ok()) {
            bytes.push(byte);
            rest = &after[2..];
        } else {
            bytes.push(*first);
            rest = after;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

impl Address {
    /// Reads `owner/repo`, an address, or a link to a page of a repository. `#` names a version.
    fn read(text: &str) -> Result<Self, Said> {
        let text = text.trim();
        let (place, mut at) = match text.split_once('#') {
            Some((place, at)) => (place.trim(), at.trim().to_owned()),
            None => (text, String::new()),
        };
        if place.is_empty() {
            return Err(EMPTY);
        }
        if !is_name(&at) && !at.is_empty() {
            return Err(AT);
        }
        let is_short = place.starts_with("git@") || place.starts_with("ssh://");
        if is_short {
            let url = place.to_owned();
            return Ok(Self { url, at });
        }
        let place = place.split('?').next().unwrap_or_default();
        let bare = place
            .strip_prefix("https://")
            .or_else(|| place.strip_prefix("http://"));
        if place.contains("://") && bare.is_none() {
            return Err(SHAPE);
        }
        let bare = bare.unwrap_or(place).trim_end_matches('/');
        let mut parts: Vec<&str> = bare.split('/').collect();
        if parts.len() == 2 && !place.contains("://") && !parts[0].contains('.') {
            parts.insert(0, "github.com");
        }
        let host = parts[0];
        if host.contains('@') {
            return Err(SECRET);
        }
        if parts.len() < 3 || !host.contains('.') || parts.iter().any(|it| it.is_empty()) {
            return Err(SHAPE);
        }
        // Whatever comes after these belongs to a page. GitLab says so with a dash, and has groups in
        // groups.
        let pages = [
            "tree", "commit", "commits", "releases", "tags", "branches", "blob", "src", "-",
        ];
        let end = parts.iter().skip(3).position(|it| pages.contains(it));
        let end = end.map_or(parts.len(), |it| it + 3);
        let page = &parts[end..];
        let page = page.strip_prefix(&["-"]).unwrap_or(page);
        let named = match page {
            ["tree" | "commit", rest @ ..] => rest,
            ["releases", "tag", rest @ ..] | ["tags" | "releases", rest @ ..] => rest,
            ["src", "branch" | "tag" | "commit", rest @ ..] => rest,
            _ => &[],
        };
        if !named.is_empty() {
            at = decoded(&named.join("/"));
            if !is_name(&at) {
                return Err(AT);
            }
        }
        let url = format!("https://{}", parts[..end].join("/"));
        Ok(Self { url, at })
    }
}

impl Desk {
    pub(super) fn install_from_git(&mut self) {
        let mut dialog = Dialog::new(
            self.say("从 Git 安装插件", "Install a Plugin from Git"),
            self.say("继续", "Continue"),
            Self::look_up_repository,
        );
        dialog.detail = self
            .say(
                "可以粘贴仓库、发行版或标签的链接。用 #名字 指定标签、分支或提交，不写就用最新的版本标签。",
                "Paste a link to a repository, a release or a tag. #name picks a tag, a branch or a commit. Without it, that is the newest version.",
            )
            .into();
        let label = self.say("仓库地址", "Repository");
        dialog.field = Some((label.into(), String::new()));
        dialog.required = true;
        self.open_dialog(dialog);
    }

    /// Finds out which commit it would be, and shows that.
    fn look_up_repository(&mut self, text: String) {
        let address = match Address::read(&text) {
            Ok(address) => address,
            Err(said) => return self.dialog_failed(self.say(said.0, said.1).into()),
        };
        let request = json!({ "url": address.url, "ref": address.at });
        let look = "plugins:resolveGitSource";
        self.client.ask(look, vec![request], move |desk, found| {
            // Whoever closed the dialog does not want it any more.
            let is_open = desk.dialog.as_ref().is_some_and(|it| it.busy);
            if !is_open {
                return;
            }
            let found = found.unwrap_or_else(|error| json!({ "ok": false, "error": error }));
            if found["ok"] != true {
                let error = found["error"].as_str().or(found["reason"].as_str());
                let said = desk.plugin_trouble(error.unwrap_or_default());
                return desk.dialog_failed(said);
            }
            desk.confirm_repository(&found);
        });
    }

    fn confirm_repository(&mut self, found: &Value) {
        let commit: String = written(&found["commit"]).chars().take(7).collect();
        let name = written(&found["ref"]);
        let which = match (found["kind"].as_str(), self.chinese) {
            (Some("tag"), true) => format!("版本 {name}（提交 {commit}）"),
            (Some("tag"), false) => format!("version {name}, at commit {commit}"),
            (Some("branch"), true) => format!("分支 {name} 现在的样子（提交 {commit}）"),
            (Some("branch"), false) => format!("branch {name} as it is now, at commit {commit}"),
            (Some("default-branch"), true) => format!("最新的提交 {commit}，仓库里没有版本标签"),
            (Some("default-branch"), false) => {
                format!("the latest commit {commit}, as there are no version tags")
            }
            (_, true) => format!("提交 {commit}"),
            (_, false) => format!("commit {commit}"),
        };
        let url = written(&found["url"]);
        let owner = url.trim_end_matches(".git").rsplit(['/', ':']).nth(1);
        let request = json!({
            "kind": "git", "url": url, "ref": found["ref"], "expectedCommit": found["commit"],
        });
        let (repository, version) = (self.say("仓库", "Repository"), self.say("安装", "Installs"));
        let facts = format!("{repository}  {url}\n{version}  {which}");
        let owner = owner.unwrap_or(&url).to_owned();
        self.trust_and_install(&owner, facts, request);
    }

    pub(super) fn install_from_folder(&mut self) {
        let pick = "shell:pickDirectory";
        self.client.ask(pick, vec![json!({})], |desk, chosen| {
            let Some(folder) = chosen.unwrap_or_default().as_str().map(ToOwned::to_owned) else {
                return;
            };
            let request = json!({ "kind": "local-path", "path": folder });
            let facts = format!(
                "{}  {}",
                desk.say("文件夹", "Folder"),
                desk.short_path(&folder)
            );
            let who = desk.say("这个文件夹", "this folder");
            desk.trust_and_install(who, facts, request);
        });
    }

    fn trust_and_install(&mut self, who: &str, facts: String, request: Value) {
        self.ask_for_trust(who, facts, move |desk| {
            if let Some(dialog) = desk.dialog.as_mut() {
                dialog.busy = true;
            }
            let install = "plugins:install";
            desk.client
                .ask(install, vec![request.clone()], |desk, told| {
                    let told = told.unwrap_or_else(|error| json!({ "ok": false, "error": error }));
                    if told["ok"] == false {
                        let said = desk.plugin_trouble(&written(&told["error"]));
                        return desk.dialog_failed(said);
                    }
                    desk.close_dialog();
                    desk.load_plugins();
                    let key = written(&told["pluginKey"]);
                    desk.open_plugin_place(Place::One(key.clone()));
                    desk.wear(&key);
                });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_addresses_the_way_people_copy_them() {
        for (text, url, at) in [
            ("acme/dusk", "https://github.com/acme/dusk", ""),
            ("acme/dusk#v1.2.0", "https://github.com/acme/dusk", "v1.2.0"),
            ("gitlab.com/a/b/c.git", "https://gitlab.com/a/b/c.git", ""),
            (
                "https://github.com/a/b/tree/feat/x",
                "https://github.com/a/b",
                "feat/x",
            ),
            (
                "https://github.com/a/b/releases/tag/v1%2B2",
                "https://github.com/a/b",
                "v1+2",
            ),
            (
                "https://github.com/a/b/releases",
                "https://github.com/a/b",
                "",
            ),
            (
                "https://github.com/a/b/blob/main/x.md",
                "https://github.com/a/b",
                "",
            ),
            (
                "https://github.com/a/b/?tab=readme#main",
                "https://github.com/a/b",
                "main",
            ),
            (
                "https://gitlab.com/a/b/c/-/tags/v2",
                "https://gitlab.com/a/b/c",
                "v2",
            ),
            (
                "https://codeberg.org/a/b/src/branch/dev",
                "https://codeberg.org/a/b",
                "dev",
            ),
            ("git@github.com:a/b.git#v1", "git@github.com:a/b.git", "v1"),
            ("ssh://git@host/a/b", "ssh://git@host/a/b", ""),
        ] {
            let read = Address::read(text).unwrap();
            assert_eq!((read.url.as_str(), read.at.as_str()), (url, at), "{text}");
        }
        for (text, said) in [
            ("  ", EMPTY),
            ("https://me:secret@github.com/a/b", SECRET),
            ("a/b#-x", AT),
            ("a/b#x..y", AT),
            ("dusk", SHAPE),
            ("file:///tmp/x", SHAPE),
            ("https://github.com/a", SHAPE),
            ("ext::sh -c id", SHAPE),
        ] {
            assert_eq!(Address::read(text), Err(said), "{text}");
        }
    }
}
