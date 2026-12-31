//! Where the files of a workspace are, and how one asks the backend about them.

use serde_json::{json, Value};
use std::rc::Rc;

use super::editor::Document;
use super::files::within;
use super::Desk;

/// Begins the folder of a repository within a workspace, in the names of tabs.
const WITHIN: &str = "::repo::";

#[derive(Clone, Debug, PartialEq)]
pub struct Home {
    pub workspace: String,
    pub project: String,
    pub folder: String,
    /// The SSH host it is on.
    pub host: Option<String>,
    /// There is a repository right there.
    pub git: bool,
}

impl Home {
    /// A request about the files in there.
    pub fn about(&self, mut request: Value) -> Value {
        if let Some(host) = &self.host {
            request["connectionId"] = json!(host);
        }
        request
    }

    /// A request about its repository.
    pub fn of_git(&self, mut request: Value) -> Value {
        request["worktreePath"] = json!(self.folder);
        request["repoId"] = json!(self.project);
        self.about(request)
    }

    /// The whole path of something in there.
    pub fn path(&self, inside: &str) -> String {
        let folder = self.folder.trim_end_matches('/');
        if inside.is_empty() {
            folder.to_owned()
        } else {
            format!("{folder}/{inside}")
        }
    }

    pub fn inside<'a>(&self, path: &'a str) -> Option<&'a str> {
        within(path, &self.folder)
    }
}

/// The folder something is in, and its own name.
pub fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

impl Desk {
    pub(super) fn home_of(&self, workspace: &str) -> Option<Home> {
        if let Some(space) = self.space(workspace) {
            let project = self.projects.iter().find(|it| it.id == space.project);
            return Some(Home {
                workspace: workspace.to_owned(),
                project: space.project.clone(),
                folder: space.path.clone(),
                host: project.and_then(|it| it.host.clone()),
                git: project.is_some_and(|it| !it.folder),
            });
        }
        None
    }

    /// What a home is called in the names of tabs: its workspace, and a repository within that.
    pub(super) fn name_of(&self, home: &Home) -> String {
        let whole = self.home_of(&home.workspace);
        match whole.as_ref().and_then(|it| it.inside(&home.folder)) {
            Some(inner) => format!("{}{WITHIN}{inner}", home.workspace),
            None => home.workspace.clone(),
        }
    }

    pub(super) fn home_named(&self, name: &str) -> Option<Home> {
        let Some((workspace, inner)) = name.split_once(WITHIN) else {
            return self.home_of(name);
        };
        let home = self.home_of(workspace)?;
        Some(Home {
            folder: home.path(inner),
            git: true,
            ..home
        })
    }

    /// The one the user is in.
    pub(super) fn here(&self) -> Option<Home> {
        self.home_of(self.workspace.as_deref()?)
    }

    /// Active folder/workspace `Home` for the right sidebar and contextual tools:
    /// the active workspace in `Mode::Workspace`, or the active global chat's bound folder in `Mode::Chat`.
    pub(super) fn effective_home(&self) -> Option<Home> {
        match self.mode {
            super::Mode::Workspace => self.here(),
            super::Mode::Chat => self
                .active_chat
                .as_deref()
                .and_then(|id| self.chat_home(id)),
            _ => None,
        }
    }

    /// The repository a file is in, which can be one within that of its workspace.
    pub(super) fn repo_around(&self, home: &Home, path: &str) -> Home {
        let all = self.homes_within(home).into_iter();
        let around = all.filter(|it| it.inside(path).is_some());
        let around = around.max_by_key(|it| it.folder.len());
        around.unwrap_or_else(|| home.clone())
    }

    pub(super) fn is_in_git(&self, document: &Document) -> bool {
        self.repo_around(&document.home, &document.path).git
    }

    /// The repositories in a folder that is no repository itself.
    pub(super) fn homes_within(&self, home: &Home) -> Vec<Home> {
        if home.git {
            // The repository itself, and those within it where something changed.
            let changes = self.repo(home).map(|it| Rc::clone(&it.changes));
            let changes = changes.unwrap_or_default();
            let inner = changes.iter().filter(|it| it.is_repo);
            let mut inner: Vec<Home> = inner
                .map(|it| Home {
                    folder: home.path(&it.path),
                    ..home.clone()
                })
                .collect();
            // One that was chosen stays, though nothing is left to do in it.
            let chosen = self.side.repo_in.get(&home.workspace).cloned();
            inner.extend(chosen.filter(|it| *it != home.folder).map(|folder| Home {
                folder,
                ..home.clone()
            }));
            inner.sort_by(|a, b| a.folder.cmp(&b.folder));
            inner.dedup_by(|a, b| a.folder == b.folder);
            inner.insert(0, home.clone());
            return inner;
        }
        let projects = self.projects.iter().filter(|it| !it.folder);
        let within =
            projects.filter(|it| it.path == home.folder || home.inside(&it.path).is_some());
        let own = |id: &str| {
            let mut spaces = self.spaces.get(id)?.iter();
            Some(spaces.find(|it| it.main)?.id.clone())
        };
        let mut all: Vec<Home> = within
            .filter_map(|it| self.home_of(&own(&it.id)?))
            .collect();
        all.sort_by(|a, b| a.folder.cmp(&b.folder));
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_about_a_folder() {
        let mut home = Home {
            workspace: "p::/w/a".into(),
            project: "p".into(),
            folder: "/w/a".into(),
            host: None,
            git: true,
        };
        assert_eq!(home.path("src/x.rs"), "/w/a/src/x.rs");
        assert_eq!(home.path(""), "/w/a");
        assert_eq!(home.inside("/w/a/src/x.rs"), Some("src/x.rs"));
        assert_eq!(split("src/x.rs"), ("src", "x.rs"));
        assert_eq!(split("x.rs"), ("", "x.rs"));
        let ask = home.of_git(json!({ "staged": true }));
        assert_eq!(
            ask,
            json!({ "staged": true, "worktreePath": "/w/a", "repoId": "p" })
        );
        home.host = Some("box".into());
        assert_eq!(home.about(json!({}))["connectionId"], "box");
    }
}
