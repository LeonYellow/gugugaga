//! Looks only in some projects, or on some hosts. Tab turns the list into what there is to choose, and
//! back.

use gugugaga_kit::element::*;
use std::rc::Rc;

use super::{fit, Goal, Section, STAYS};
use crate::desk::model::{Project, Space};
use crate::desk::parts::*;
use crate::desk::Desk;

/// Stands for this computer among the hosts.
const HERE: &str = "";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    hosts: Vec<String>,
    projects: Vec<String>,
}

impl Filter {
    pub fn is_on(&self) -> bool {
        !self.hosts.is_empty() || !self.projects.is_empty()
    }

    pub fn admits(&self, project: &Project) -> bool {
        let host = project.host.as_deref().unwrap_or(HERE);
        let is_there = self.hosts.is_empty() || self.hosts.iter().any(|it| it == host);
        is_there && (self.projects.is_empty() || self.projects.contains(&project.id))
    }

    fn turn(all: &mut Vec<String>, id: &str) {
        match all.iter().position(|it| it == id) {
            Some(at) => drop(all.remove(at)),
            None => all.push(id.to_owned()),
        }
    }
}

/// One line of what there is to choose.
struct Choice {
    id: String,
    name: String,
    about: String,
    count: usize,
}

impl Desk {
    pub(super) fn admits(&self, filter: &Filter, space: &Space) -> bool {
        if !filter.is_on() {
            return true;
        }
        match self.projects.iter().find(|it| it.id == space.project) {
            Some(project) => filter.admits(project),
            // The folders of a group are on this computer, and in no project.
            None => {
                let is_here = filter.hosts.iter().any(|it| it == HERE);
                filter.projects.is_empty() && (filter.hosts.is_empty() || is_here)
            }
        }
    }

    pub(super) fn host_name(&self, id: &str) -> String {
        if id == HERE {
            return self.say("这台电脑", "This Computer").into();
        }
        id.to_owned()
    }

    fn hosts_to_choose(&self) -> Vec<Choice> {
        let mut ids = vec![HERE.to_owned()];
        for project in self.shown_projects() {
            let host = project.host.clone().unwrap_or_default();
            if !ids.contains(&host) {
                ids.push(host);
            }
        }
        let choice = |id: String| {
            let within = self.shown_projects();
            let within = within.filter(|it| it.host.as_deref().unwrap_or(HERE) == id);
            let spaces = within.filter_map(|it| self.spaces.get(&it.id));
            Choice {
                name: self.host_name(&id),
                about: String::new(),
                count: spaces.map(Vec::len).sum(),
                id,
            }
        };
        ids.into_iter().map(choice).collect()
    }

    fn projects_to_choose(&self) -> Vec<Choice> {
        let choice = |project: &Project| Choice {
            id: project.id.clone(),
            name: project.name.clone(),
            about: self.short_path(&project.path),
            count: self.spaces.get(&project.id).map_or(0, Vec::len),
        };
        let mut all: Vec<Choice> = self.shown_projects().map(choice).collect();
        all.sort_by(|a, b| {
            let by_name = || a.name.to_lowercase().cmp(&b.name.to_lowercase());
            b.count.cmp(&a.count).then_with(by_name)
        });
        all
    }

    /// Whether there is anything to choose from.
    pub(super) fn can_filter(&self) -> bool {
        self.projects_to_choose().len() > 1 || self.hosts_to_choose().len() > 1
    }

    /// Hosts and projects with those checked that are looked in.
    pub(super) fn filter_sections(&self, filter: &Filter, typed: &[String]) -> Vec<Section> {
        let quiet = self.theme.muted_foreground;
        let line = |of: &'static str, it: Choice, chosen: &[String]| {
            let is_on = chosen.contains(&it.id);
            let check = if is_on {
                icon("checkmark.circle.fill", 14.0, self.theme.primary)
            } else {
                icon("circle", 14.0, quiet)
            };
            let own = it.id.clone();
            Goal {
                key: format!("{STAYS}{of} {}", it.id),
                sign: check,
                title: it.name,
                detail: it.about,
                words: String::new(),
                tail: it.count.to_string(),
                go: Rc::new(move |desk| {
                    desk.change_filter(|filter| {
                        let all = if of == "host" {
                            &mut filter.hosts
                        } else {
                            &mut filter.projects
                        };
                        Filter::turn(all, &own);
                    });
                }),
            }
        };
        let mut sections = Vec::new();
        let axes = [
            (
                "host",
                self.say("主机", "Hosts"),
                self.hosts_to_choose(),
                &filter.hosts,
            ),
            (
                "project",
                self.say("项目", "Projects"),
                self.projects_to_choose(),
                &filter.projects,
            ),
        ];
        for (of, title, all, chosen) in axes {
            if all.len() < 2 {
                continue;
            }
            let fitting = all.into_iter().filter(|it| {
                fit(typed, &it.name.to_lowercase(), &it.about.to_lowercase()).is_some()
            });
            let goals = fitting.map(|it| line(of, it, chosen)).collect();
            sections.push(Section::new(title, goals));
        }
        sections
    }

    fn change_filter(&mut self, change: impl FnOnce(&mut Filter)) {
        if let Some(reach) = self.reach_mut() {
            change(&mut reach.filter);
        }
    }

    /// What is chosen, below the field. A click takes it back.
    pub(super) fn filter_chips(&self, filter: &Filter) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let chip = |of: &'static str, id: &String, name: String| {
            let own = id.clone();
            row([
                words(&name, 11.5, theme.foreground).max_width(150.0),
                icon("xmark", 8.0, quiet),
            ])
            .key(format!("chip {of} {id}"))
            .name(format!("filtered {name}"))
            .hint(self.say("不只看这个", "Do not look only here"))
            .gap(5.0)
            .height(20.0)
            .pad_x(7.0)
            .radius(5.0)
            .background(theme.accent)
            .hover(theme.accent.alpha(0.6))
            .on_click(on(move |desk| {
                desk.change_filter(|filter| {
                    filter.hosts.retain(|it| of != "host" || *it != own);
                    filter.projects.retain(|it| of != "project" || *it != own);
                });
            }))
        };
        let mut chips: Vec<Element> = Vec::new();
        for id in &filter.hosts {
            chips.push(chip("host", id, self.host_name(id)));
        }
        for id in &filter.projects {
            let project = self.projects.iter().find(|it| it.id == *id);
            chips.extend(project.map(|it| chip("project", id, it.name.clone())));
        }
        let none = self.say("全部清除", "Clear all");
        row([
            icon("line.3.horizontal.decrease", 11.0, quiet),
            sideways(chips).gap(5.0).align(Align::Center).grow(),
            row([words(none, 11.5, quiet)])
                .name("clear palette filter")
                .hover(theme.accent)
                .radius(4.0)
                .pad_x(5.0)
                .on_click(on(|desk| {
                    desk.change_filter(|filter| *filter = Filter::default());
                })),
        ])
        .name("palette filter")
        .gap(8.0)
        .height(32.0)
        .pad(0.0, 14.0, 4.0, 18.0)
    }

    /// Turns the list into what there is to choose, or back.
    pub(super) fn toggle_filter_page(&mut self) {
        if !self.can_filter() {
            return self.step_palette(1);
        }
        let Some(palette) = self.palette.as_mut() else {
            return;
        };
        palette.turn_filter_page();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn admits_what_fits_both_choices() {
        let project =
            |id: &str, host: &str| Project::read(&json!({ "id": id, "connectionId": host }));
        let (here, there) = (project("a", ""), project("b", "box"));
        let mut filter = Filter::default();
        assert!(!filter.is_on() && filter.admits(&here) && filter.admits(&there));
        Filter::turn(&mut filter.hosts, "box");
        assert!(filter.is_on() && !filter.admits(&here) && filter.admits(&there));
        Filter::turn(&mut filter.projects, "a");
        assert!(!filter.admits(&here) && !filter.admits(&there));
        Filter::turn(&mut filter.hosts, "box");
        assert!(filter.admits(&here) && !filter.admits(&there));
    }
}
