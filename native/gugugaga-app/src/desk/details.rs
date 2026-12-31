//! What the user says of a workspace: its name, a note, and the issues and pull requests it is for.

use gugugaga_kit::element::*;
use gugugaga_kit::markdown::Block;
use gugugaga_kit::prose::Prose;
use serde_json::json;
use std::rc::Rc;

use super::model::{Link, Space};
use super::parts::*;
use super::Desk;

/// The details of a workspace while they are written.
pub struct Details {
    space: String,
    name: String,
    note: String,
    links: Vec<Link>,
    /// The number or address of one more, and what is wrong with it.
    more: String,
    looking: bool,
    refused: Option<String>,
    focus: Part,
    /// Issues belong to a project on GitHub.
    has_links: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Name,
    Note,
    More,
}

impl Part {
    fn next(self, has_links: bool) -> Self {
        match self {
            Self::Name => Self::Note,
            Self::Note if has_links => Self::More,
            Self::Note | Self::More => Self::Name,
        }
    }
}

/// Return saves, but in a note it begins a new line, and with a link still written it adds that.
fn details_key(key: Key, part: Part) -> bool {
    match key {
        Key::Enter { .. } if part == Part::More => super::enter(Desk::add_link),
        Key::Enter { .. } if part == Part::Name => super::enter(Desk::save_details),
        Key::Escape => super::enter(Desk::uncover),
        Key::Tab | Key::BackTab => super::enter(move |desk| {
            desk.write_details(|it| it.focus = part.next(it.has_links));
        }),
        _ => return false,
    }
    true
}

impl Desk {
    pub(super) fn edit_details(&mut self, space: &Space) {
        self.uncover();
        self.leave_peek();
        let home = self.home_of(&space.id);
        self.details = Some(Details {
            space: space.id.clone(),
            name: space.name.clone(),
            note: space.comment.clone(),
            links: space.links.clone(),
            more: String::new(),
            looking: false,
            refused: None,
            focus: Part::Note,
            has_links: !space.is_folder() && home.is_some_and(|it| it.git),
        });
    }

    fn write_details(&mut self, change: impl FnOnce(&mut Details)) {
        if let Some(details) = self.details.as_mut() {
            change(details);
        }
    }

    pub(super) fn save_details(&mut self) {
        let Some(details) = self.details.take() else {
            return;
        };
        self.want_keys();
        let Some(space) = self.space(&details.space).cloned() else {
            return;
        };
        let mut updates = json!({});
        let name = details.name.trim();
        if !name.is_empty() && name != space.name {
            updates["displayName"] = json!(name);
        }
        let note = details.note.trim();
        if note != space.comment {
            updates["comment"] = json!(note);
        }
        if details.links != space.links {
            let first = |is_pull: bool| {
                let link = details.links.iter().find(|it| it.is_pull == is_pull);
                json!(link.map(|it| it.number))
            };
            let all: Vec<_> = details.links.iter().map(Link::write).collect();
            updates["linkedItems"] = json!(all);
            updates["linkedPR"] = first(true);
            updates["linkedIssue"] = first(false);
            let issue = details.links.iter().find(|it| !it.is_pull);
            updates["linkedWorkItem"] = json!(issue.map(Link::write));
        }
        if updates.as_object().is_some_and(|it| !it.is_empty()) {
            self.update_space(&details.space, updates);
        }
    }

    /// GitHub Issue/PR lookup is unavailable in this build.
    fn add_link(&mut self) {
        self.save_details();
    }

    pub(super) fn details_layer(&self) -> Option<Element> {
        let (theme, details) = (&self.theme, self.details.as_ref()?);
        let quiet = theme.muted_foreground;
        let label = |zh, en| words(self.say(zh, en), 12.0, quiet);
        let title = self.say("工作区详情", "Workspace Details");
        let mut parts = vec![words(title, 15.0, theme.foreground).semibold()];

        let mut name = typed(theme, &details.name, self.say("名称", "Name"));
        name.focused = details.focus == Part::Name;
        name.changed = Some(hears(|desk, text| {
            desk.write_details(|it| (it.name, it.focus) = (text, Part::Name));
        }));
        name.key = Some(Rc::new(|key| details_key(key, Part::Name)));
        let name = boxed(theme, field(name).name("details name"));
        parts.push(column([label("显示的名称", "Name shown"), name]).gap(5.0));

        let hint = self.say(
            "想记下来的事，可以用 Markdown",
            "Whatever is worth keeping. Markdown works",
        );
        let mut note = typed(theme, &details.note, hint);
        note.multiline = true;
        note.focused = details.focus == Part::Note;
        note.changed = Some(hears(|desk, text| {
            desk.write_details(|it| (it.note, it.focus) = (text, Part::Note));
        }));
        note.key = Some(Rc::new(|key| details_key(key, Part::Note)));
        let note = field(note).name("details note");
        let note = boxed(theme, note.min_height(96.0).max_height(260.0));
        parts.push(column([label("备注", "Note"), note]).gap(5.0));
        if details.has_links {
            parts.push(self.links_part(details));
        }
        let cancel = self.say("取消", "Cancel");
        let save = self.say("保存", "Save");
        parts.push(
            row([
                words(
                    if cfg!(windows) {
                        self.say("Ctrl+Enter 保存", "Ctrl+Enter saves")
                    } else {
                        self.say("⌘↩ 保存", "⌘↩ saves")
                    },
                    12.0,
                    quiet,
                )
                .grow(),
                button(theme, cancel, Kind::Quiet, on(Self::uncover)),
                button(theme, save, Kind::Primary, on(Self::save_details)),
            ])
            .gap(8.0),
        );
        let panel = column(parts).width(460.0).gap(14.0).padding(18.0);
        Some(floating(theme, "workspace details", panel))
    }

    fn links_part(&self, details: &Details) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let title = self.say("关联的 Issue 和 PR", "Issues and pull requests");
        let mut parts = vec![words(title, 12.0, quiet)];
        for (at, link) in details.links.iter().enumerate() {
            let sign = if link.is_pull {
                "arrow.triangle.pull"
            } else {
                "smallcircle.filled.circle"
            };
            let remove = symbol(
                theme,
                "xmark",
                self.say("取消关联", "Remove"),
                on(move |desk| {
                    desk.write_details(|it| {
                        if at < it.links.len() {
                            it.links.remove(at);
                        }
                    });
                }),
            );
            let line = row([
                icon(sign, 12.0, quiet),
                words(format!("#{}", link.number), 12.5, theme.foreground),
                words(&link.title, 12.5, quiet).grow(),
                remove,
            ]);
            parts.push(
                line.name(format!("linked #{}", link.number))
                    .gap(6.0)
                    .height(28.0)
                    .pad(0.0, 2.0, 0.0, 8.0)
                    .radius(6.0)
                    .background(theme.muted.alpha(0.6)),
            );
        }
        let hint = self.say(
            "输入编号或粘贴链接，按回车添加",
            "A number or a link, then Return",
        );
        let mut more = typed(theme, &details.more, hint);
        more.focused = details.focus == Part::More;
        more.changed = Some(hears(|desk, text| {
            desk.write_details(|it| {
                (it.more, it.focus, it.refused) = (text, Part::More, None);
            });
        }));
        more.key = Some(Rc::new(|key| details_key(key, Part::More)));
        let mut line = vec![field(more).name("one more link").grow()];
        if details.looking {
            line.push(spinner(12.0));
        }
        parts.push(boxed(theme, row(line).gap(6.0).grow()));
        let refused = details.refused.as_ref();
        parts.extend(refused.map(|it| words(it, 12.0, theme.destructive).lines(3)));
        column(parts).gap(5.0)
    }

    /// A note the way it is read.
    pub(super) fn written_note(&self, blocks: &[Block]) -> Element {
        let chinese = self.chinese;
        let more = move |count: usize| {
            if chinese {
                format!("显示全部 {count} 行")
            } else {
                format!("Show all {count} lines")
            }
        };
        let prose = Prose {
            theme: &self.theme,
            size: 12.5,
            follow: hears(|desk: &mut Self, link: String| desk.open_address(&link)),
            copy: Rc::new(|text: String| gugugaga_kit::clipboard::write(&text)),
            copy_hint: self.say("复制代码", "Copy code"),
            offer: None,
            menu: None,
            more: &more,
            picture: &|_| None,
            diagram: None,
            toggle_task: None,
        };
        prose.column(blocks)
    }
}
