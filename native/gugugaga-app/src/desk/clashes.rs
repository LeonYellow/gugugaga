//! All files git could not merge, in one tab: a list of them, and the one being settled beside it.

use gugugaga_kit::element::*;
use serde_json::json;

use super::home::{split, Home};
use super::model::Tab;
use super::parts::*;
use super::side::Change;
use super::Desk;
use crate::backend::new_id;

/// What the tab is, for the backend and at the end of its name.
pub const KIND: &str = "conflict-review";
const LIST: f64 = 230.0;

struct File {
    path: String,
    /// Who did what to it, such as `both_modified`.
    kind: String,
    is_settled: bool,
}

/// The conflicts of a merge, also those that are settled meanwhile.
pub struct Review {
    entity: String,
    home: Home,
    files: Vec<File>,
    chosen: Option<String>,
}

/// What happened to a file on either side, and whether one of them has no text of it.
fn story(kind: &str) -> ((&'static str, &'static str), bool) {
    match kind {
        "both_added" => (("两边都新建了它", "Both sides have added this file"), false),
        "deleted_by_us" => (
            (
                "当前分支删掉了它，合进来的还在改",
                "Your branch has deleted this file, and the other one has changed it",
            ),
            true,
        ),
        "deleted_by_them" => (
            (
                "合进来的删掉了它，当前分支还在改",
                "The other branch has deleted this file, and yours has changed it",
            ),
            true,
        ),
        "added_by_us" => (
            (
                "只有当前分支有它",
                "Only your branch has this file, under this name",
            ),
            true,
        ),
        "added_by_them" => (
            (
                "只有合进来的有它",
                "Only the other branch has this file, under this name",
            ),
            true,
        ),
        "both_deleted" => (
            (
                "两边都删掉或改名了它",
                "Both sides have deleted or renamed this file",
            ),
            true,
        ),
        _ => (("两边都改了它", "Both sides have changed this file"), false),
    }
}

impl Desk {
    fn clash_review_mut(&mut self, entity: &str) -> Option<&mut Review> {
        self.clashes.iter_mut().find(|it| it.entity == entity)
    }

    fn clash_review(&self, entity: &str) -> Option<&Review> {
        self.clashes.iter().find(|it| it.entity == entity)
    }

    /// The file that is settled in a tab right now.
    pub(super) fn clash_in_front(&self, entity: &str) -> Option<String> {
        let review = self.clash_review(entity)?;
        Some(review.home.path(review.chosen.as_ref()?))
    }

    /// Shows the conflicts of a repository in a tab, beginning with this file.
    pub(super) fn open_clashes(&mut self, home: &Home, path: Option<&str>) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        let entity = format!("{}::{KIND}", self.name_of(home));
        self.begin_review(&entity, home);
        if let (Some(path), Some(review)) = (path, self.clash_review_mut(&entity)) {
            review.chosen = Some(path.to_owned());
        }
        let room = self.rooms.get(&workspace);
        let known = room.and_then(|room| {
            let mut tabs = room.tabs.values();
            let tab = tabs.find(|it| it.kind == KIND && it.entity == entity)?;
            Some((room.group_of(&tab.id)?.to_owned(), tab.id.clone()))
        });
        if let Some((group, tab)) = known {
            return self.show_tab(&group, &tab);
        }
        let tab = new_id();
        self.wanted = Some(tab.clone());
        self.command(json!({
            "type": "openEditorTab", "workspace": workspace, "tabId": tab, "fileId": entity,
            "contentType": KIND, "groupId": self.current_group(&workspace),
            "dirtyTabIds": self.unsaved_tabs(&workspace),
        }));
    }

    fn begin_review(&mut self, entity: &str, home: &Home) {
        if self.clash_review(entity).is_none() {
            self.clashes.push(Review {
                entity: entity.to_owned(),
                home: home.clone(),
                files: Vec::new(),
                chosen: None,
            });
        }
    }

    /// Keeps up with what git says of the conflicts, and goes on with the next once one is settled.
    pub(super) fn follow_clashes(&mut self) {
        let tabs = self.rooms.values().flat_map(|it| it.tabs.values());
        let open: Vec<String> = tabs
            .filter(|it| it.kind == KIND)
            .map(|it| it.entity.clone())
            .collect();
        if self.settled && self.wanted.is_none() {
            self.clashes.retain(|it| open.contains(&it.entity));
        }
        for entity in open {
            let name = entity.strip_suffix(&format!("::{KIND}"));
            let Some(home) = name.and_then(|it| self.home_named(it)) else {
                continue;
            };
            self.follow_repo(&home);
            self.begin_review(&entity, &home);
            let Some(repo) = self.repo(&home).filter(|it| it.known) else {
                continue;
            };
            let now: Vec<(String, String)> = repo
                .conflicts()
                .map(|it| (it.path.clone(), it.conflict.clone().unwrap_or_default()))
                .collect();
            if let Some(review) = self.clash_review_mut(&entity) {
                review.follow(home, now);
            }
        }
    }

    fn choose_clash(&mut self, entity: &str, path: &str) {
        if let Some(review) = self.clash_review_mut(entity) {
            review.chosen = Some(path.to_owned());
        }
        self.want_keys();
    }

    /// Settles the conflict of a whole file: with what one side has (`ours`, `theirs`), or without the
    /// file (`delete`).
    fn settle_file(&mut self, home: &Home, path: &str, resolution: &str) {
        let request = json!({ "filePath": path, "resolution": resolution });
        self.ask_git(home, "git:resolveConflict", request);
    }

    /// What is asked of a file in which nothing can be settled line by line: a picture, or one in which
    /// git has left no signs. `keeps` says whether it can stay as it is here.
    pub(super) fn whole_sides(&self, home: &Home, change: &Change, keeps: bool) -> Element {
        let theme = &self.theme;
        let said = self.say(
            "两边都改了这个文件，里面没有能逐处选的地方",
            "Both sides changed this file, and there is nothing to choose line by line",
        );
        let mut parts = vec![
            icon("exclamationmark.triangle", 13.0, theme.warning),
            words(said, 12.5, theme.foreground).lines(2).grow(),
        ];
        for (title, side) in [
            (self.say("用当前的", "Take Ours"), "ours"),
            (self.say("用合进来的", "Take Theirs"), "theirs"),
        ] {
            let (own, path) = (home.clone(), change.path.clone());
            let act = on(move |desk: &mut Self| desk.settle_file(&own, &path, side));
            parts.push(button(theme, title, Kind::Secondary, act).height(24.0));
        }
        if keeps {
            let (own, change) = (home.clone(), change.clone());
            let act = on(move |desk: &mut Self| {
                desk.stage(&own, std::slice::from_ref(&change), true);
            });
            let title = self.say("就用现在的内容", "Keep It as It Is");
            parts.push(button(theme, title, Kind::Secondary, act).height(24.0));
        }
        row(parts)
            .key("clashes")
            .name("clashes")
            .gap(8.0)
            .pad(5.0, 10.0, 5.0, 14.0)
            .background(theme.warning.alpha(0.1))
    }

    // ---- what it looks like ----

    pub(super) fn clashes_title(&self) -> String {
        self.say("解决冲突", "Resolve Conflicts").into()
    }

    pub(super) fn clashes_page(&self, tab: &Tab, area: (f64, f64)) -> Element {
        let theme = &self.theme;
        let Some(review) = self.clash_review(&tab.entity) else {
            return space();
        };
        let left = review.files.iter().filter(|it| !it.is_settled).count();
        let content = if left == 0 {
            self.all_settled(&review.home)
        } else {
            match self.clash_in_front(&tab.entity) {
                Some(path) => self.file_view(&path, (area.0 - LIST - 1.0, area.1)),
                None => space(),
            }
        };
        row([
            self.clash_list(review, left),
            upright_line(theme.border),
            content.grow(),
        ])
        .stretch()
        .key(format!("clashes-{}", tab.id))
        .background(theme.editor)
    }

    fn clash_list(&self, review: &Review, left: usize) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let said = match (left, self.chinese) {
            (0, true) => "都解决了".to_owned(),
            (0, false) => "All resolved".to_owned(),
            (_, true) => format!("还有 {left} 个文件"),
            (1, false) => "1 file left".to_owned(),
            (_, false) => format!("{left} files left"),
        };
        let mut parts = vec![row([words(said, 12.0, quiet).medium()])
            .height(30.0)
            .pad_x(12.0)];
        for file in &review.files {
            let (folder, name) = split(&file.path);
            let is_chosen = review.chosen.as_ref() == Some(&file.path);
            let sign = if file.is_settled {
                icon("checkmark.circle.fill", 12.0, theme.success)
            } else {
                icon("exclamationmark.triangle", 12.0, theme.warning)
            };
            let color = if file.is_settled {
                quiet
            } else {
                theme.foreground
            };
            let (entity, path) = (review.entity.clone(), file.path.clone());
            let ((zh, en), _) = story(&file.kind);
            parts.push(
                row([
                    sign,
                    words(name, 13.0, color),
                    words(folder, 11.5, quiet).grow(),
                ])
                .name(format!("clashing {}", file.path))
                .hint(format!("{} · {}", file.path, self.say(zh, en)))
                .gap(7.0)
                .height(27.0)
                .pad_x(8.0)
                .radius(6.0)
                .background_if(is_chosen, theme.accent)
                .hover(theme.accent.alpha(0.5))
                .on_click(on(move |desk| desk.choose_clash(&entity, &path))),
            );
        }
        if left > 0 {
            let home = review.home.clone();
            let title = self.say("让 Agent 解决", "Resolve with an Agent");
            let act = on(move |desk: &mut Self| desk.settle_with_agent(&home));
            let ask = button(theme, title, Kind::Quiet, act)
                .height(26.0)
                .border(theme.border);
            parts.push(row([ask]).pad(10.0, 8.0, 10.0, 8.0));
        }
        column([scroll(parts).pad(4.0, 4.0, 4.0, 4.0)])
            .name("clashing files")
            .width(LIST)
            .background(theme.sidebar)
    }

    fn all_settled(&self, home: &Home) -> Element {
        let theme = &self.theme;
        let operation = self.repo(home).and_then(|it| it.operation.clone());
        let said = if operation.is_some() {
            self.say(
                "冲突都解决了，可以继续了。",
                "All conflicts are resolved. You can go on.",
            )
        } else {
            self.say("这里没有冲突了。", "There are no conflicts here.")
        };
        let mut parts = vec![
            icon("checkmark.circle", 30.0, theme.success),
            words(said, 14.0, theme.foreground).medium(),
        ];
        if operation.is_some() {
            let own = home.clone();
            let act = on(move |desk: &mut Self| desk.conclude(&own));
            parts.push(button(
                theme,
                self.say("继续", "Continue"),
                Kind::Primary,
                act,
            ));
        }
        column(parts)
            .name("all settled")
            .gap(12.0)
            .align(Align::Center)
            .justify(Align::Center)
    }

    /// What is asked of a file that one side does not have: whether it stays.
    pub(super) fn missing_side(&self, home: &Home, change: &Change) -> Option<Element> {
        let kind = change.conflict.as_deref().unwrap_or_default();
        let ((zh, en), is_missing) = story(kind);
        if !is_missing {
            return None;
        }
        let theme = &self.theme;
        let way = |title: &'static str, act: Handler<Click>| {
            button(theme, title, Kind::Secondary, act).height(24.0)
        };
        let mut parts = vec![
            icon("exclamationmark.triangle", 13.0, theme.warning),
            words(self.say(zh, en), 12.5, theme.foreground)
                .lines(2)
                .grow(),
        ];
        if kind != "both_deleted" {
            let (own, change) = (home.clone(), change.clone());
            let keep = on(move |desk: &mut Self| {
                desk.stage(&own, std::slice::from_ref(&change), true);
            });
            parts.push(way(self.say("保留这个文件", "Keep the File"), keep));
        }
        let (own, path) = (home.clone(), change.path.clone());
        let delete = on(move |desk: &mut Self| desk.settle_file(&own, &path, "delete"));
        parts.push(way(self.say("删除这个文件", "Delete the File"), delete));
        Some(
            row(parts)
                .key("clashes")
                .name("clashes")
                .gap(8.0)
                .pad(5.0, 10.0, 5.0, 14.0)
                .background(theme.warning.alpha(0.1)),
        )
    }
}

impl Review {
    fn follow(&mut self, home: Home, now: Vec<(String, String)>) {
        self.home = home;
        for file in &mut self.files {
            file.is_settled = !now.iter().any(|it| it.0 == file.path);
        }
        for (path, kind) in now {
            match self.files.iter_mut().find(|it| it.path == path) {
                Some(file) => file.kind = kind,
                None => self.files.push(File {
                    path,
                    kind,
                    is_settled: false,
                }),
            }
        }
        let is_open = |path: &String| {
            let mut files = self.files.iter();
            files.any(|it| it.path == *path && !it.is_settled)
        };
        if self.chosen.as_ref().is_some_and(is_open) {
            return;
        }
        // The next one after that which was just settled, or the first.
        let at = self
            .files
            .iter()
            .position(|it| Some(&it.path) == self.chosen.as_ref());
        let after = self.files.iter().skip(at.unwrap_or(0));
        let mut next = after.chain(&self.files).filter(|it| !it.is_settled);
        self.chosen = next.next().map(|it| it.path.clone()).or(self.chosen.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_on_with_the_next() {
        let home = Home {
            workspace: "p::/w".into(),
            project: "p".into(),
            folder: "/w".into(),
            host: None,
            git: true,
        };
        let mut review = Review {
            entity: "e".into(),
            home: home.clone(),
            files: Vec::new(),
            chosen: Some("b".into()),
        };
        let now = |all: &[&str]| {
            let one = |it: &&str| ((*it).to_owned(), "both_modified".to_owned());
            all.iter().map(one).collect::<Vec<_>>()
        };
        review.follow(home.clone(), now(&["a", "b", "c"]));
        assert_eq!(review.chosen.as_deref(), Some("b"));
        review.follow(home.clone(), now(&["a", "c"]));
        assert_eq!(review.chosen.as_deref(), Some("c"));
        review.follow(home.clone(), now(&["a"]));
        assert_eq!(review.chosen.as_deref(), Some("a"));
        assert_eq!(review.files.iter().filter(|it| it.is_settled).count(), 2);
        // The last one stays in front when nothing is left, and what comes back is open again.
        review.follow(home.clone(), now(&[]));
        assert_eq!(review.chosen.as_deref(), Some("a"));
        review.follow(home, now(&["b"]));
        assert_eq!(review.chosen.as_deref(), Some("b"));
    }
}
