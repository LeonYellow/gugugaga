//! What a graph looks like: which branches it shows, a line for each commit, and all about one of them.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight, Scrolled};
use gugugaga_kit::menu::Item;
use gugugaga_kit::theme::{Rgba, Theme};
use std::rc::Rc;

use super::lanes::{APART, HIGH};
use super::{Files, Filter, Graph};
use crate::backend::now;
use crate::desk::brought::FileIcons;
use crate::desk::chat::moment;
use crate::desk::compare::counts;
use crate::desk::home::{split, Home};
use crate::desk::model::Tab;
use crate::desk::parts::*;
use crate::desk::refs::{Ref, Sort};
use crate::desk::side::Commit;
use crate::desk::sidebar::ago;
use crate::desk::Desk;

const BAR: f64 = 34.0;
/// How wide what is said of one commit is, and how much has to be left beside it.
const ABOUT: f64 = 320.0;
const LEAST: f64 = 420.0;
/// No graph takes more than this from the messages beside it.
const WIDEST: f64 = 200.0;

/// The branch that is checked out, and then all others by turns.
fn colors(theme: &Theme) -> Vec<Rgba> {
    let all: [u32; 5] = if theme.dark {
        [0xffb000, 0xdc267f, 0xce9178, 0x40b0a6, 0xb66dff]
    } else {
        [0xd98f00, 0xdc267f, 0x994f00, 0x2f9c92, 0x9a4de8]
    };
    let own = Rgba::hex(if theme.dark { 0x3794ff } else { 0x007acc });
    [own].into_iter().chain(all.map(Rgba::hex)).collect()
}

impl Desk {
    pub(in crate::desk) fn graph_title(&self) -> String {
        self.say("Git 图谱", "Git Graph").into()
    }

    pub(in crate::desk) fn graph_page(&self, tab: &Tab, area: (f64, f64)) -> Element {
        let theme = &self.theme;
        let Some(graph) = self.graph(&tab.entity) else {
            return space();
        };
        let said = |text: &str| {
            let text = words(text, 13.0, theme.muted_foreground).lines(4);
            column([text])
                .padding(20.0)
                .align(Align::Center)
                .justify(Align::Center)
        };
        let content = if let Some(reason) = &graph.refused {
            said(reason)
        } else if !graph.known {
            column([spinner(16.0)])
                .align(Align::Center)
                .justify(Align::Center)
        } else if graph.commits.is_empty() {
            said(self.say("还没有提交", "No commits yet"))
        } else {
            self.graph_list(graph, area.0)
        };
        let has_room = area.0 >= ABOUT + LEAST;
        let about = graph.chosen().map(|it| self.about_one(graph, it));
        let whole = match about {
            Some(about) if has_room => row([
                column([content.grow()]).grow(),
                upright_line(theme.border),
                column([about]).width(ABOUT),
            ])
            .stretch(),
            Some(about) => column([
                content.grow(),
                line(theme.border),
                column([about]).height((area.1 * 0.42).max(160.0)),
            ]),
            None => column([content.grow()]),
        };
        column([self.graph_bar(graph), line(theme.border), whole.grow()])
            .key(format!("graph-{}", tab.id))
            .name("graph")
            .background(theme.background)
    }

    fn graph_bar(&self, graph: &Graph) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let filter = self.graphs.filter(&graph.home.workspace);
        let title = match &filter {
            Filter::All => self.say("所有分支", "All Branches"),
            Filter::Head => self.say("当前分支", "Current Branch"),
            Filter::Some(_) => self.say("选定的分支", "Chosen Branches"),
        };
        let own = graph.entity.clone();
        let shown = vec![words(title, 12.5, theme.foreground).grow()];
        let ways = menu(move |desk| desk.graph_ways(&own));
        let mut parts = vec![chooser(theme, "shown branches", shown, ways)
            .height(24.0)
            .width(130.0)];
        if let Filter::Some(names) = &filter {
            for id in names {
                let name = id.splitn(3, '/').nth(2).unwrap_or(id);
                let (entity, gone) = (graph.entity.clone(), id.clone());
                parts.push(
                    row([
                        words(name, 12.0, theme.foreground).shrink(),
                        icon("xmark", 8.0, quiet),
                    ])
                    .name(format!("without {name}"))
                    .gap(5.0)
                    .height(22.0)
                    .max_width(180.0)
                    .shrink()
                    .pad_x(8.0)
                    .radius(6.0)
                    .background(theme.secondary)
                    .hover(theme.accent)
                    .on_click(on(move |desk| {
                        let name = Ref {
                            id: gone.clone(),
                            name: String::new(),
                            sort: Sort::Branch,
                        };
                        desk.turn_ref(&entity, &name);
                    })),
                );
            }
        }
        parts.push(space());
        if graph.known {
            let count = graph.commits.len();
            let more = if graph.more { "+" } else { "" };
            let said = if self.chinese {
                format!("{count}{more} 个提交")
            } else {
                format!("{count}{more} commits")
            };
            parts.push(words(said, 12.0, quiet));
        }
        if graph.asking {
            parts.push(spinner(11.0));
        }
        let entity = graph.entity.clone();
        let hint = self.say("重新读取", "Read again");
        parts.push(self.small_symbol("arrow.clockwise", hint, move |desk| {
            desk.read_graph(&entity, false);
        }));
        row(parts)
            .key("graph bar")
            .gap(6.0)
            .height(BAR)
            .pad(0.0, 8.0, 0.0, 8.0)
    }

    fn graph_ways(&self, entity: &str) -> Vec<Item> {
        let Some(graph) = self.graph(entity) else {
            return Vec::new();
        };
        let filter = self.graphs.filter(&graph.home.workspace);
        let way = |zh, en, way: Filter| -> Item {
            let (own, is_on) = (entity.to_owned(), filter == way);
            let act = item(self.say(zh, en), move |desk| {
                desk.filter_graph(&own, way.clone());
            });
            act.checked(is_on).into()
        };
        let (own, home) = (entity.to_owned(), graph.home.clone());
        let title = if matches!(filter, Filter::Some(_)) {
            self.say("再加一个分支或标签…", "Add a Branch or Tag…")
        } else {
            self.say("只看某个分支或标签…", "Only a Branch or Tag…")
        };
        vec![
            way("所有分支", "All Branches", Filter::All),
            way("当前分支", "Current Branch", Filter::Head),
            Item::Line,
            item(title, move |desk| {
                let own = own.clone();
                let hint = desk.say("看哪个分支或标签", "Which branch or tag");
                desk.choose_ref(
                    &home,
                    hint,
                    |_| true,
                    move |desk, name| {
                        desk.turn_ref(&own, name);
                    },
                );
            })
            .into(),
        ]
    }

    fn graph_list(&self, graph: &Graph, width: f64) -> Element {
        let commits = Rc::clone(&graph.commits);
        let wide = ((graph.widest as f64 + 1.0) * APART).min(WIDEST);
        let spaces = self.spaces.get(&graph.home.project);
        let spaces = spaces.into_iter().flatten();
        let view = GraphView {
            theme: self.theme.clone(),
            chinese: self.chinese,
            home: graph.home.clone(),
            entity: graph.entity.clone(),
            commits: Rc::clone(&commits),
            rows: Rc::clone(&graph.rows),
            colors: colors(&self.theme),
            wide,
            is_narrow: width < 620.0,
            chosen: graph.chosen.clone(),
            current: graph.current.clone(),
            checked_out: spaces
                .filter(|it| !it.branch.is_empty())
                .map(|it| (format!("refs/heads/{}", it.branch), it.id.clone()))
                .collect(),
            now: now(),
        };
        let own = graph.entity.clone();
        list(List {
            margin: 4.0,
            place: Some(Rc::clone(&graph.place)),
            reveal: graph.reveal,
            scrolled: Some(hears(move |desk: &mut Self, at: Scrolled| {
                if at.nears_end {
                    desk.read_graph(&own, true);
                }
            })),
            ..List::new(
                commits.len(),
                RowHeight::Exactly(HIGH),
                move |at| commits[at].id.clone(),
                move |at| view.row(at),
            )
        })
        .name("commits")
    }

    // ---- one of them ----

    fn about_one(&self, graph: &Graph, commit: &Commit) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let home = &graph.home;
        let mut parts = vec![words(&commit.subject, 14.0, theme.foreground)
            .semibold()
            .lines(4)];
        let (look, of_menu) = (
            (home.clone(), commit.id.clone()),
            (home.clone(), commit.clone()),
        );
        let small = |title: &'static str, act: Handler<Click>| {
            button(theme, title, Kind::Secondary, act).height(24.0)
        };
        let more = self.say("更多操作", "More");
        parts.push(
            row([
                small(
                    self.say("查看改动", "Show Changes"),
                    on(move |desk| desk.look_at_commit(&look.0, &look.1, true)),
                ),
                row([words(more, 13.0, theme.foreground).medium()])
                    .name(more)
                    .height(24.0)
                    .pad_x(12.0)
                    .radius(7.0)
                    .background(theme.secondary)
                    .hover(theme.accent)
                    .opens(menu(move |desk| desk.commit_ways(&of_menu.0, &of_menu.1))),
            ])
            .gap(6.0),
        );
        let body = commit.body();
        if !body.is_empty() {
            parts.push(words(body, 12.5, theme.foreground).lines(0));
        }
        let author = if commit.email.is_empty() {
            commit.author.clone()
        } else {
            format!("{} <{}>", commit.author, commit.email)
        };
        parts.push(
            column([
                words(author, 12.0, quiet).lines(2),
                words(moment(self.chinese, commit.at, now()), 12.0, quiet),
            ])
            .gap(2.0),
        );
        let id = commit.id.clone();
        parts.push(
            row([
                words(&commit.id[..commit.id.len().min(12)], 11.5, quiet).mono(),
                self.small_symbol(
                    "doc.on.doc",
                    self.say("复制哈希", "Copy hash"),
                    move |_| gugugaga_kit::clipboard::write(&id),
                ),
            ])
            .gap(4.0),
        );
        if !commit.parents.is_empty() {
            let mut line = vec![words(self.say("来自", "Parents"), 12.0, quiet)];
            for parent in &commit.parents {
                let (entity, id) = (graph.entity.clone(), parent.clone());
                let short = &parent[..parent.len().min(7)];
                line.push(
                    row([words(short, 11.5, theme.info).mono()])
                        .name(format!("parent {short}"))
                        .height(20.0)
                        .pad_x(5.0)
                        .radius(4.0)
                        .hover(theme.accent)
                        .on_click(on(move |desk| desk.go_to_commit(&entity, &id))),
                );
            }
            parts.push(row(line).wrap().gap(4.0));
        }
        let about = column(parts).gap(10.0).pad(14.0, 14.0, 10.0, 14.0);
        let mut all = vec![about, line(theme.border)];
        all.push(match &graph.files {
            Files::Waiting => row([spinner(13.0)])
                .justify(Align::Center)
                .pad(14.0, 0.0, 0.0, 0.0),
            Files::Refused(reason) => {
                row([words(reason, 12.0, quiet).lines(6)]).pad(10.0, 14.0, 0.0, 14.0)
            }
            Files::Known(files) => {
                let title = if self.chinese {
                    format!("{} 个文件", files.len())
                } else {
                    let ending = if files.len() == 1 { "" } else { "s" };
                    format!("{} file{ending}", files.len())
                };
                let title = row([words(title, 12.0, quiet).medium()]).pad(8.0, 14.0, 2.0, 14.0);
                let lines = files
                    .iter()
                    .take(300)
                    .map(|it| file_line(theme, &self.icons, (home, &commit.id), it));
                column([title].into_iter().chain(lines)).pad(0.0, 0.0, 12.0, 0.0)
            }
        });
        scroll(all)
            .key(format!("about {}", commit.id))
            .name("about commit")
            .background(theme.sidebar)
    }
}

/// A file a commit has changed.
fn file_line(
    theme: &Theme,
    icons: &Rc<FileIcons>,
    (home, id): (&Home, &str),
    change: &crate::desk::side::Change,
) -> Element {
    let (folder, name) = split(&change.path);
    let mut parts = vec![
        icons.file(theme, &change.path, 12.0),
        words(name, 12.5, change.sign.color(theme)),
        words(folder, 11.5, theme.muted_foreground).grow(),
    ];
    parts.extend(counts(
        theme,
        change.added.unwrap_or(0),
        change.removed.unwrap_or(0),
    ));
    let (own, id, path) = (home.clone(), id.to_owned(), change.path.clone());
    let of_menu = (home.clone(), change.path.clone());
    let inner = row(parts)
        .name(format!("committed {}", change.path))
        .gap(6.0)
        .height(24.0)
        .grow()
        .pad_x(8.0)
        .radius(5.0)
        .hover(theme.accent)
        .on_click(hears(move |desk: &mut Desk, click: Click| {
            desk.look_at_file(&own, &id, &path, click.count > 1);
        }))
        .on_menu(menu(move |desk| desk.changed_menu(&of_menu.0, &of_menu.1)));
    row([inner]).pad_x(6.0)
}

/// What it takes to draw the commits in sight.
struct GraphView {
    theme: Theme,
    chinese: bool,
    home: Home,
    entity: String,
    commits: Rc<Vec<Commit>>,
    rows: Rc<Vec<super::lanes::Row>>,
    colors: Vec<Rgba>,
    wide: f64,
    is_narrow: bool,
    chosen: Option<String>,
    current: Option<String>,
    /// Branches that are checked out in a workspace, and in which one.
    checked_out: std::collections::HashMap<String, String>,
    now: u64,
}

impl GraphView {
    fn row(&self, at: usize) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let (Some(commit), Some(lanes)) = (self.commits.get(at), self.rows.get(at)) else {
            return space();
        };
        let is_chosen = self.chosen.as_ref() == Some(&commit.id);
        let lines = sketch(lanes.draw(&self.colors, theme.background), self.wide, HIGH);
        let mut parts = Vec::new();
        for name in commit.refs.iter().take(3) {
            parts.push(self.badge(name, commit));
        }
        if commit.refs.len() > 3 {
            let rest: Vec<&str> = commit.refs[3..].iter().map(|it| it.name.as_str()).collect();
            let count = words(format!("+{}", rest.len()), 11.0, quiet);
            parts.push(row([count]).hint(rest.join("\n")));
        }
        let color = if lanes.is_head {
            theme.foreground
        } else {
            theme.foreground.alpha(0.9)
        };
        let subject = words(&commit.subject, 13.0, color).grow();
        parts.push(if lanes.is_head {
            subject.medium()
        } else {
            subject
        });
        if !self.is_narrow {
            parts.push(row([words(&commit.author, 12.0, quiet)]).width(110.0));
        }
        let when = ago(self.chinese, commit.at, self.now);
        parts.push(
            row([words(when, 12.0, quiet)])
                .width(62.0)
                .justify(Align::End),
        );
        let (own, id) = (self.entity.clone(), commit.id.clone());
        let home = self.home.clone();
        let of_menu = (self.home.clone(), commit.clone());
        row([lines, row(parts).gap(6.0).height(HIGH).grow()])
            .name(format!("graphed {}", commit.short))
            .height(HIGH)
            .pad(0.0, 12.0, 0.0, 4.0)
            .background_if(is_chosen, theme.accent)
            .hover(theme.accent.alpha(0.5))
            .on_click(hears(move |desk: &mut Desk, click: Click| {
                desk.choose_commit(&own, &id);
                if click.count > 1 {
                    desk.look_at_commit(&home, &id, true);
                }
            }))
            .on_menu(menu(move |desk| desk.commit_ways(&of_menu.0, &of_menu.1)))
    }

    /// A branch or a tag that is at a commit.
    fn badge(&self, name: &Ref, commit: &Commit) -> Element {
        let theme = &self.theme;
        let is_current = self.current.as_ref() == Some(&name.id);
        let color = match name.sort {
            _ if is_current => self.colors[0],
            Sort::Branch => theme.success,
            Sort::Remote => Rgba::hex(if theme.dark { 0xb66dff } else { 0x8a3fdb }),
            Sort::Tag => theme.warning,
        };
        let mut parts = vec![
            icon(name.sign(), 9.0, color),
            words(&name.name, 11.0, theme.foreground).shrink(),
        ];
        let elsewhere = self.checked_out.get(&name.id).filter(|_| !is_current);
        if elsewhere.is_some() {
            parts.push(icon("arrow.up.right", 8.0, theme.muted_foreground));
        }
        let (home, own, commit) = (self.home.clone(), name.clone(), commit.clone());
        let elsewhere = elsewhere.cloned();
        let badge = row(parts)
            .name(format!("ref {}", name.name))
            .hint(name.name.clone())
            .gap(3.0)
            .height(18.0)
            .max_width(170.0)
            .shrink()
            .pad_x(6.0)
            .radius(9.0)
            .border(color.alpha(0.55))
            .background(color.alpha(if is_current { 0.22 } else { 0.1 }));
        badge.on_menu(menu(move |desk| {
            desk.ref_ways(&home, &own, &commit, elsewhere.as_deref())
        }))
    }
}
