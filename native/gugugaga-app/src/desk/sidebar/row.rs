//! A workspace in the sidebar.

use gugugaga_kit::element::*;
use gugugaga_kit::theme::Rgba;

use super::choices::Mark;
use super::{ago, family, Row, STEP};
use crate::desk::drag::Load;
use crate::desk::model::{Maker, Space};
use crate::desk::parts::*;
use crate::desk::{now, Desk, Mode};

fn named_text(label: &str, unread: bool, color: Rgba) -> Element {
    let name = words(label, 13.0, color);
    if unread {
        name.semibold()
    } else {
        name
    }
}

impl Desk {
    /// What a row tells beside the name.
    fn row_marks(&self, row: &Row) -> Vec<Element> {
        let space = &row.space;
        let quiet = self.theme.muted_foreground;
        let shows = |mark| self.choices.shows(mark);
        let mut all = Vec::new();
        let mut add = |is: bool, sign: &str, name: &str| {
            if is {
                all.push(icon(sign, 11.0, quiet).name(name));
            }
        };
        let made =
            |mark, by: fn(&Maker) -> bool| shows(mark) && space.maker.as_ref().is_some_and(by);
        add(
            made(Mark::Automated, |it| matches!(it, Maker::Automation { .. })),
            "calendar.badge.clock",
            "made by automation",
        );
        add(
            made(Mark::Cli, |it| *it == Maker::Cli),
            "terminal",
            "made by cli",
        );
        add(
            shows(Mark::Note) && !space.comment.trim().is_empty(),
            "note.text",
            "note",
        );
        add(
            shows(Mark::Issue) && space.links.iter().any(|it| !it.is_pull),
            "smallcircle.filled.circle",
            "issue",
        );
        if row.apart && shows(Mark::Host) {
            let own = self.projects.iter().find(|it| it.id == space.project);
            all.extend(own.and_then(|it| self.host_sign(it)));
        }
        all
    }

    pub(super) fn space_line(&self, line: &Row) -> Element {
        if let Some(project) = &line.project {
            return self.merged_project_line(project, line);
        }
        let (theme, space) = (&self.theme, &line.space);
        let quiet = theme.muted_foreground;
        let shown = self
            .workspace
            .as_deref()
            .filter(|_| self.mode == Mode::Workspace);
        let current = self.walk.marked().or(shown) == Some(space.id.as_str());
        let picked = self.picks.has(&space.id);
        let leaving = self.leaving.contains(&space.id);
        let color = if current || picked || space.unread {
            theme.foreground
        } else {
            quiet
        };
        let label = self.space_display_name(space);
        let mut inset = 16.0 + line.depth as f64 * STEP;
        let mut head = if line.apart && space.is_folder() {
            icon("folder", 13.0, quiet)
        } else if line.apart {
            self.mark(&space.project, 15.0)
        } else {
            named_text(label, space.unread, color)
        };
        if line.below > 0 {
            // It stands in front of the name, which stays in line with those of the others.
            inset -= 13.0;
            let key = family(&space.id);
            let sign = self.fold_sign(line.folded);
            let fold = sign
                .name(format!("children of {}", space.name))
                .height(24.0)
                .on_click(on(move |desk| desk.fold(&key)));
            head = row([fold, head]).gap(3.0).shrink();
        }
        let mut parts = vec![head];
        // The project takes the room its workspace leaves.
        let mut owner = gugugaga_kit::element::space();
        if line.apart {
            parts.push(named_text(label, space.unread, color));
            let name = self.owner_name(space);
            if name != space.name {
                owner = words(name, 11.0, quiet).grow();
            }
        }
        for (is, sign) in [
            (space.is_folder() && !line.apart, "folder"),
            (space.main, "house"),
            (space.pinned && !line.apart, "pin"),
            (self.muted.contains(&space.id), "bell.slash"),
            (self.sleeps(&space.id), "moon.zzz"),
        ] {
            if is {
                parts.push(icon(sign, 11.0, quiet));
            }
        }
        if space.nameless.is_some() {
            parts.push(icon("exclamationmark.triangle", 11.0, theme.warning).name("nameless"));
        }
        parts.push(owner);
        // What is not shown in rows of its own.
        let mut hidden: Vec<&Space> = Vec::new();
        if line.folded {
            let below = self.descendants(&space.id).into_iter();
            hidden.extend(below.filter_map(|it| self.space(&it)));
        }
        if !self.choices.shows(Mark::Agents) {
            hidden.push(space);
        }
        // That it is unread shows by itself.
        let works = hidden.iter().any(|it| self.work_in(&it.id).is_some());
        if works || (line.folded && !space.unread) {
            parts.extend(self.folded_sign(&hidden));
        }
        // A long name makes room for these, and not the other way round.
        let mut end = self.row_marks(line);
        if space.unread {
            end.push(icon("circle.fill", 7.0, theme.info).name("unread"));
        }
        if !leaving {
            let ws_chat = space.id.clone();
            let tip = self.say("在此工作区新建会话", "New session in this workspace");
            end.push(
                row([icon("square.and.pencil", 11.5, quiet.alpha(0.75))])
                    .name(format!("new session in {}", space.name))
                    .hint(tip)
                    .justify(Align::Center)
                    .size(20.0, 20.0)
                    .radius(5.0)
                    .hover(theme.accent)
                    .on_click(on(move |desk| {
                        desk.new_workspace_session(&ws_chat, None);
                    })),
            );
        }
        end.push(if leaving {
            spinner(11.0)
        } else {
            words(
                ago(self.chinese, space.active_at, crate::backend::now()),
                11.0,
                quiet,
            )
        });
        let first = row([row(parts).gap(6.0).grow(), row(end).gap(6.0)]).gap(6.0);
        let shown = match &line.branch {
            None => first.height(32.0),
            Some(branch) => {
                let left = if line.below > 0 { 13.0 } else { 0.0 };
                let branch = row([
                    icon("arrow.triangle.branch", 10.0, quiet),
                    words(branch, 11.0, quiet).grow(),
                ]);
                let branch = branch.gap(4.0).pad(0.0, 0.0, 0.0, left);
                column([first.height(20.0), branch.height(16.0)])
                    .gap(1.0)
                    .pad_y(4.0)
                    .height(46.0)
            }
        };
        let (id, own, over) = (space.id.clone(), space.clone(), space.id.clone());
        let (load, title) = (Load::Space(space.id.clone()), space.name.clone());
        let faint = if self.is_carried(&load) || leaving {
            0.4
        } else {
            1.0
        };
        let back = if picked {
            Some(theme.info.alpha(if theme.dark { 0.28 } else { 0.16 }))
        } else {
            current.then(|| theme.accent.alpha(if theme.dark { 0.6 } else { 1.0 }))
        };
        let mut shown = row([shown.grow()])
            .name(format!("workspace {}", space.name))
            .grow()
            .pad(0.0, 12.0, 0.0, inset)
            .radius(8.0)
            .opacity(faint)
            .hover(back.unwrap_or(theme.sidebar_accent))
            .on_hover(hears(move |desk: &mut Self, inside| {
                desk.point_at(&over, inside);
            }));
        if let Some(back) = back {
            shown = shown.background(back);
        }
        if current && self.walk.has_keys {
            shown = shown.border(theme.ring);
        }
        if !leaving {
            shown = shown
                .on_click(hears(move |desk: &mut Self, click| {
                    desk.click_space(&id, click);
                }))
                .on_drag(hears(move |desk: &mut Self, drag| {
                    desk.carry(load.clone(), &title, drag);
                }))
                .on_menu(menu(move |desk| desk.menu_of(&own)));
        }
        row([shown]).pad(1.0, 8.0, 1.0, 8.0)
    }

    /// Compact single-row representation for projects that currently have only 1 workspace.
    fn merged_project_line(&self, project: &crate::desk::model::Project, line: &Row) -> Element {
        let (theme, space) = (&self.theme, &line.space);
        let quiet = theme.muted_foreground;
        let shown = self
            .workspace
            .as_deref()
            .filter(|_| self.mode == Mode::Workspace);
        let current = self.walk.marked().or(shown) == Some(space.id.as_str());
        let picked = self.picks.has(&space.id);
        let leaving = self.leaving.contains(&space.id);
        let color = if current || picked || space.unread {
            theme.foreground
        } else {
            theme.foreground.alpha(0.88)
        };
        let label = self.project_display_name(project);
        let mut left: Vec<Element> = vec![
            self.mark(&project.id, 16.0),
            words(label, 13.0, color).semibold().shrink(),
        ];
        if !project.folder && !space.branch.is_empty() {
            left.push(
                row([
                    icon("arrow.triangle.branch", 9.5, quiet.alpha(0.8)),
                    words(&space.branch, 11.0, quiet.alpha(0.85)).shrink(),
                ])
                .gap(3.0)
                .shrink(),
            );
        }
        left.extend(self.host_sign(project));
        if self.muted.contains(&space.id) {
            left.push(icon("bell.slash", 11.0, quiet));
        }
        if self.sleeps(&space.id) {
            left.push(icon("moon.zzz", 11.0, quiet));
        }
        if !self.choices.shows(Mark::Agents) {
            left.extend(self.folded_sign(&[space]));
        }
        left.push(gugugaga_kit::element::space());

        let mut end = self.row_marks(line);
        if space.unread {
            end.push(icon("circle.fill", 7.0, theme.info).name("unread"));
        }
        if !leaving {
            if !project.home {
                let ws_chat = space.id.clone();
                let tip = self.say("在此项目新建会话", "New session in this project");
                end.push(
                    row([icon("square.and.pencil", 11.5, quiet.alpha(0.8))])
                        .name(format!("new session in {}", space.name))
                        .hint(tip)
                        .justify(Align::Center)
                        .size(20.0, 20.0)
                        .radius(5.0)
                        .hover(theme.accent)
                        .on_click(on(move |desk| {
                            desk.new_workspace_session(&ws_chat, None);
                        })),
                );
            }
            if !project.folder {
                let pid = project.id.clone();
                let add_label = self.say("新建工作区", "New workspace");
                end.push(
                    row([icon("plus", 12.0, quiet.alpha(0.85))])
                        .name(add_label)
                        .hint(add_label)
                        .justify(Align::Center)
                        .size(20.0, 20.0)
                        .radius(5.0)
                        .hover(theme.accent)
                        .on_click(on(move |desk| desk.new_workspace(&pid, ""))),
                );
            }
        }
        if leaving {
            end.push(spinner(11.0));
        } else if !project.home && space.active_at > 0 {
            end.push(words(
                ago(self.chinese, space.active_at, now()),
                10.5,
                quiet,
            ));
        }

        let (id, over) = (space.id.clone(), space.id.clone());
        let (own_proj, own_space) = (project.clone(), space.clone());
        let load = Load::Project(project.id.clone());
        let title = project.name.clone();
        let faint = if self.is_carried(&load) || leaving {
            0.4
        } else {
            1.0
        };
        let back = if picked {
            Some(theme.info.alpha(if theme.dark { 0.28 } else { 0.16 }))
        } else {
            current.then(|| theme.accent.alpha(if theme.dark { 0.6 } else { 1.0 }))
        };
        let inset = 8.0 + line.depth as f64 * STEP;
        let inner = row([row(left).gap(6.0).grow(), row(end).gap(4.0)])
            .name(format!("workspace {}", space.name))
            .gap(4.0)
            .height(32.0)
            .grow();
        let mut shown = row([inner])
            .name(format!("project {}", project.name))
            .grow()
            .pad(0.0, 6.0, 0.0, inset)
            .radius(8.0)
            .opacity(faint)
            .hover(back.unwrap_or(theme.sidebar_accent))
            .on_hover(hears(move |desk: &mut Self, inside| {
                desk.point_at(&over, inside);
            }));
        if let Some(back) = back {
            shown = shown.background(back);
        }
        if current && self.walk.has_keys {
            shown = shown.border(theme.ring);
        }
        if !leaving {
            shown = shown
                .on_click(hears(move |desk: &mut Self, click| {
                    desk.click_space(&id, click);
                }))
                .on_drag(hears(move |desk: &mut Self, drag| {
                    desk.carry(load.clone(), &title, drag);
                }))
                .on_menu(menu(move |desk| {
                    desk.merged_project_space_menu(&own_proj, &own_space)
                }));
        }
        row([shown]).pad(1.0, 8.0, 1.0, 8.0)
    }
}
