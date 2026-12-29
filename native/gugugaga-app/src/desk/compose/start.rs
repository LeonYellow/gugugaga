//! What a new workspace starts from: a branch, tag, or commit. These are looked for in the
//! palette, which holds the workspace as far as it is written and gives it back.

use gugugaga_kit::element::icon;
use serde_json::json;
use std::rc::Rc;

use super::Draft;
use crate::desk::palette::{fit, Goal};
use crate::desk::Desk;

/// How many branches are listed at once.
const BRANCHES: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sought {
    Branch,
}

/// The palette while it looks for a start.
pub struct Search {
    pub draft: Draft,
    sought: Sought,
    /// What each is called, and what it is or would be called here.
    branches: Vec<(String, String)>,
    /// For which words these were found. Until others are, they are looked through here.
    found_for: String,
    loading: bool,
    error: Option<String>,
}

impl Search {
    pub fn hint(&self, chinese: bool) -> &'static str {
        if chinese {
            "从哪个分支或提交开始"
        } else {
            "Start from which branch or commit"
        }
    }

    /// Why nothing is listed.
    pub fn excuse(&self, chinese: bool) -> String {
        let said = match (&self.error, self.loading, chinese) {
            (Some(error), ..) => error,
            (None, true, true) => "正在查找…",
            (None, true, false) => "Looking…",
            (None, false, true) => "没有找到",
            (None, false, false) => "Nothing found",
        };
        said.to_owned()
    }
}

impl Desk {
    /// Opens the palette to look for a start, and puts what is written so far aside.
    pub(super) fn look_for_start(&mut self, sought: Sought) {
        let Some(draft) = self.draft.take_if(|it| !it.busy) else {
            return;
        };
        self.search_in_palette(Search {
            draft,
            sought,
            branches: Vec::new(),
            found_for: String::new(),
            loading: true,
            error: None,
        });
        self.ask_for_starts();
    }

    /// Something else was typed.
    pub(in crate::desk) fn starts_typed(&mut self) {
        let Some((_, search)) = self.searched() else {
            return;
        };
        (search.error, search.loading) = (None, true);
        self.ask_for_starts();
    }

    fn ask_for_starts(&mut self) {
        let Some((query, search)) = self.searched() else {
            return;
        };
        let (query, sought) = (query.trim().to_owned(), search.sought);
        let project = search.draft.project.clone();
        // Whatever comes back counts only while the same is still looked for.
        let still = {
            let query = query.clone();
            move |it: &(&str, &mut Search)| it.0.trim() == query && it.1.sought == sought
        };
        let request = json!({ "repoId": project, "query": query, "limit": BRANCHES });
        let channel = "repos:searchBaseRefDetails";
        self.ask_anew("starts".into(), channel, request, move |desk, told| {
            let Some((_, search)) = desk.searched().filter(still) else {
                return;
            };
            search.loading = false;
            match told {
                Ok(told) => {
                    let all = told.as_array().into_iter().flatten();
                    let names = all.map(|it| {
                        let name = |of: &str| it[of].as_str().unwrap_or_default().to_owned();
                        (name("refName"), name("localBranchName"))
                    });
                    (search.branches, search.found_for) = (names.collect(), query);
                }
                Err(error) => search.error = Some(error),
            }
        });
    }

    /// What the palette offers while it looks for a start.
    pub(in crate::desk) fn start_goals(&self, search: &Search, query: &str) -> Vec<Goal> {
        let (theme, query) = (&self.theme, query.trim());
        let quiet = theme.muted_foreground;
        let typed: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(Into::into)
            .collect();
        // These were found for other words, so only some of them may fit.
        let fits = |text: &str| {
            search.found_for == query || fit(&typed, &text.to_lowercase(), "").is_some()
        };
        type Base = Option<(String, Option<String>)>;
        let branch = |name: &str, title: String, tail: &str, base: Base| Goal {
            key: format!("branch {name}"),
            sign: icon("arrow.triangle.branch", 14.0, quiet),
            title,
            detail: String::new(),
            words: String::new(),
            tail: tail.into(),
            go: Rc::new(move |desk| {
                let (base, local) = base.clone().unzip();
                desk.edit_draft(|it| {
                    (it.base, it.local, it.goes_on) = (base, local.flatten(), false);
                });
                desk.learn_setup();
            }),
        };
        let usual = &search.draft.usual_base;
        let mut goals = Vec::new();
        if !usual.is_empty() && fit(&typed, &usual.to_lowercase(), "").is_some() {
            let tail = self.say("默认", "Default");
            goals.push(branch(usual, usual.clone(), tail, None));
        }
        let others = search.branches.iter();
        let others = others.filter(|it| it.0 != *usual && fits(&it.0));
        goals.extend(others.map(|(name, local)| {
            let local = Some(local.clone()).filter(|it| !it.is_empty());
            branch(name, name.clone(), "", Some((name.clone(), local)))
        }));
        let is_listed = query == usual || search.branches.iter().any(|it| it.0 == query);
        if !query.is_empty() && !is_listed && !search.loading {
            let title = if self.chinese {
                format!("用“{query}”（标签或提交）")
            } else {
                format!("Use “{query}”, a tag or a commit")
            };
            goals.push(branch("typed", title, "", Some((query.to_owned(), None))));
        }
        goals
    }
}
