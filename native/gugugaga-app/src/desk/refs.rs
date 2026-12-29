//! Branches and tags, and choosing one of them by a few letters of its name.

use gugugaga_kit::element::icon;
use serde_json::{json, Value};
use std::rc::Rc;

use super::home::Home;
use super::palette::{fit, Goal, Palette};
use super::Desk;

/// How many are offered at once.
const SHOWN: usize = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Branch,
    Remote,
    Tag,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ref {
    /// Its whole name, such as `refs/heads/main`.
    pub id: String,
    pub name: String,
    pub sort: Sort,
}

impl Ref {
    pub fn read(value: &Value) -> Option<Self> {
        let id = value["id"].as_str()?.to_owned();
        let sort = if id.starts_with("refs/heads/") {
            Sort::Branch
        } else if id.starts_with("refs/remotes/") {
            Sort::Remote
        } else if id.starts_with("refs/tags/") {
            Sort::Tag
        } else {
            return None;
        };
        Some(Self {
            name: value["name"].as_str()?.to_owned(),
            id,
            sort,
        })
    }

    pub fn sign(&self) -> &'static str {
        match self.sort {
            Sort::Branch => "arrow.triangle.branch",
            Sort::Remote => "cloud",
            Sort::Tag => "tag",
        }
    }

    /// The branch it would be here, without the name of where it is from.
    pub fn local(&self) -> &str {
        match self.sort {
            Sort::Remote => self.name.split_once('/').map_or(&self.name, |it| it.1),
            _ => &self.name,
        }
    }
}

/// What is chosen from, and what becomes of it.
pub struct Refs {
    pub hint: &'static str,
    all: Vec<Ref>,
    pub loading: bool,
    fits: fn(&Ref) -> bool,
    done: RefDone,
}

type RefDone = Rc<dyn Fn(&mut Desk, &Ref)>;

impl Desk {
    /// Lets the user choose one of the branches and tags of a repository that fit.
    pub(super) fn choose_ref(
        &mut self,
        home: &Home,
        hint: &'static str,
        fits: fn(&Ref) -> bool,
        done: impl Fn(&mut Self, &Ref) + 'static,
    ) {
        self.uncover();
        self.palette = Some(Palette::of_refs(Refs {
            hint,
            all: Vec::new(),
            loading: true,
            fits,
            done: Rc::new(done),
        }));
        let request = home.of_git(json!({}));
        self.client.ask("git:refs", vec![request], |desk, found| {
            let refs = desk.palette.as_mut().and_then(Palette::refs_mut);
            if let Some(refs) = refs {
                let found = found.unwrap_or_default();
                let found = found.as_array().into_iter().flatten();
                let found = found.filter_map(Ref::read);
                refs.all = found.filter(|it| (refs.fits)(it)).collect();
                refs.loading = false;
            }
        });
    }

    /// Those that fit what was typed, the best first, or those that changed last.
    pub(super) fn ref_goals(&self, refs: &Refs, typed: &[String]) -> Vec<Goal> {
        let mut fitting: Vec<(u32, &Ref)> = refs
            .all
            .iter()
            .filter_map(|it| {
                let name = it.name.to_lowercase();
                Some((fit(typed, &name, &name)?, it))
            })
            .collect();
        fitting.sort_by_key(|it| std::cmp::Reverse(it.0));
        let goal = |(_, it): (u32, &Ref)| {
            let (own, done) = (it.clone(), Rc::clone(&refs.done));
            let tail = match it.sort {
                Sort::Branch => self.say("分支", "Branch"),
                Sort::Remote => self.say("远程分支", "Remote branch"),
                Sort::Tag => self.say("标签", "Tag"),
            };
            Goal {
                key: format!("ref {}", it.id),
                sign: icon(it.sign(), 13.0, self.theme.muted_foreground),
                title: it.name.clone(),
                detail: String::new(),
                words: String::new(),
                tail: tail.into(),
                go: Rc::new(move |desk| done(desk, &own)),
            }
        };
        fitting.into_iter().take(SHOWN).map(goal).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_what_names_stand_for() {
        let read = |id: &str, name: &str| Ref::read(&json!({ "id": id, "name": name }));
        let remote = read("refs/remotes/origin/a/b", "origin/a/b").unwrap();
        assert_eq!((remote.sort, remote.local()), (Sort::Remote, "a/b"));
        let branch = read("refs/heads/a/b", "a/b").unwrap();
        assert_eq!((branch.sort, branch.local()), (Sort::Branch, "a/b"));
        assert_eq!(read("refs/tags/v1", "v1").unwrap().sort, Sort::Tag);
        assert_eq!(read("abc", "abc"), None);
    }
}
