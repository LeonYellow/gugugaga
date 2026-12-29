//! Looks for something in a file or in what changed, and puts something else there. ⌘F opens it.

use gugugaga_kit::editor::Editor;
use gugugaga_kit::element::*;
use std::ops::Range;
use std::rc::Rc;

use super::compare::Hit;
use super::editor::seek::{self, Wanted};
use super::parts::*;
use super::Desk;

/// Where something is looked for: in the file of this path, or in the comparison of this name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Where {
    File(String),
    Comparison(String),
}

/// What is looked for, and where it is.
#[derive(Default)]
pub struct Seek {
    pub wanted: Wanted,
    with: String,
    replaces: bool,
    /// Places in the text of an editor, or in a list of what changed.
    found: Vec<Range<usize>>,
    pub hits: Rc<Vec<Hit>>,
    pub at: Option<usize>,
    /// It is no regular expression.
    wrong: bool,
    /// Which of the two fields has the keyboard.
    in_field: Option<bool>,
}

impl Seek {
    fn count(&self) -> usize {
        self.found.len().max(self.hits.len())
    }
}

impl Desk {
    /// What ⌘F looks through.
    fn searched_here(&self) -> Option<Where> {
        let document = self.current_document().filter(|it| it.is_text());
        let file = document.map(|it| Where::File(it.path.clone()));
        file.or_else(|| Some(Where::Comparison(self.current_comparison()?.entity.clone())))
    }

    pub(super) fn can_seek(&self) -> bool {
        self.searched_here().is_some()
    }

    fn seek_mut(&mut self, place: &Where) -> Option<&mut Option<Seek>> {
        match place {
            Where::File(path) => Some(&mut self.document_mut(path)?.seek),
            Where::Comparison(entity) => Some(&mut self.comparison_mut(entity)?.seek),
        }
    }

    fn seek(&mut self, place: &Where) -> Option<&mut Seek> {
        self.seek_mut(place)?.as_mut()
    }

    fn searched_editor(&self, place: &Where) -> Option<Rc<Editor>> {
        match place {
            Where::File(path) => self.document(path)?.editor().cloned(),
            Where::Comparison(entity) => self.comparison(entity)?.own_editor(),
        }
    }

    pub(super) fn open_seek(&mut self, replaces: bool) {
        let picked = self.picked_text();
        let Some(place) = self.searched_here() else {
            return;
        };
        if let Where::File(path) = &place {
            self.stop_reading(path);
        }
        let Some(own) = self.seek_mut(&place) else {
            return;
        };
        let is_new = own.is_none();
        let seek = own.get_or_insert_with(Seek::default);
        if !is_new && seek.in_field.is_some() && picked.is_none() && seek.replaces == replaces {
            return self.close_seek(&place);
        }
        (seek.replaces, seek.in_field) = (replaces, Some(false));
        if let Some(picked) = picked {
            seek.wanted.text = picked;
        }
        self.look_for_in(&place);
        self.show_places(&place);
    }

    fn close_seek(&mut self, place: &Where) {
        if let Some(seek) = self.seek_mut(place) {
            *seek = None;
        }
        if let Some(editor) = self.searched_editor(place) {
            editor.select_found();
        }
        if let Where::Comparison(entity) = place {
            self.forget_hits(entity);
        }
        self.want_keys();
    }

    fn change_seek(&mut self, place: &Where, change: impl FnOnce(&mut Seek)) {
        if let Some(seek) = self.seek(place) {
            change(seek);
            self.look_for_in(place);
            self.show_places(place);
        }
    }

    /// The text of a file is another one now.
    pub(super) fn look_for_in_file(&mut self, path: &str) {
        self.look_for_in(&Where::File(path.to_owned()));
    }

    /// Finds all places of what is looked for. The nearest one after the caret is the current one.
    pub(super) fn look_for_in(&mut self, place: &Where) {
        let editor = self.searched_editor(place);
        let Some(wanted) = self.seek(place).map(|it| it.wanted.clone()) else {
            return;
        };
        let Some(editor) = editor else {
            let Where::Comparison(entity) = place else {
                return;
            };
            let hits = self.find_hits(entity, &wanted);
            if let Some(seek) = self.seek(place) {
                let before = seek.at.and_then(|it| seek.hits.get(it)).cloned();
                seek.wrong = hits.is_none();
                seek.hits = Rc::new(hits.unwrap_or_default());
                let same = before.and_then(|it| seek.hits.iter().position(|hit| *hit == it));
                seek.at = same.or((!seek.hits.is_empty()).then_some(0));
            }
            return;
        };
        let found = seek::find(&editor.text(), &wanted);
        let caret = editor.caret_unit();
        let Some(seek) = self.seek(place) else { return };
        seek.wrong = found.is_none();
        let old = seek.at.and_then(|it| seek.found.get(it)).map(|it| it.start);
        seek.found = found.unwrap_or_default();
        let from = old.unwrap_or(caret);
        let next = seek.found.partition_point(|it| it.start < from);
        let next = if next < seek.found.len() { next } else { 0 };
        seek.at = (!seek.found.is_empty()).then_some(next);
        // Nothing moves only because somebody types elsewhere.
        editor.mark_found(seek.found.clone(), seek.at);
    }

    fn show_places(&mut self, place: &Where) {
        let editor = self.searched_editor(place);
        let Some(seek) = self.seek(place) else { return };
        let (found, at) = (seek.found.clone(), seek.at);
        match (editor, place) {
            (Some(editor), _) => editor.show_found(found, at),
            (None, Where::Comparison(entity)) => self.show_hit(entity),
            _ => {}
        }
    }

    fn step_found(&mut self, place: &Where, by: isize) {
        if let Some(seek) = self.seek(place) {
            let count = seek.count() as isize;
            if let Some(at) = seek.at.filter(|_| count > 0) {
                seek.at = Some((at as isize + by).rem_euclid(count) as usize);
            }
            self.show_places(place);
        }
    }

    /// Something is looked for in what is in front.
    pub(super) fn is_seeking(&self) -> bool {
        match self.searched_here() {
            Some(Where::File(path)) => self.document(&path).is_some_and(|it| it.seek.is_some()),
            Some(Where::Comparison(entity)) => {
                let comparison = self.comparison(&entity);
                comparison.is_some_and(|it| it.seek.is_some())
            }
            None => false,
        }
    }

    /// ⌘G goes on, wherever the keyboard is.
    pub(super) fn seek_on(&mut self, by: isize) {
        if let Some(place) = self.searched_here() {
            self.step_found(&place, by);
        }
    }

    /// Replaces the current place, or all of them.
    fn replace_found(&mut self, place: &Where, all: bool) {
        let Where::File(path) = place else { return };
        let Some(document) = self.document_mut(path).filter(|it| it.can_be_changed()) else {
            return;
        };
        let editor = document.editor().cloned();
        let (Some(seek), Some(editor)) = (&mut document.seek, editor) else {
            return;
        };
        let mut new = seek::replaced(&editor.text(), &seek.wanted, &seek.with);
        if !all {
            let here = seek.at.and_then(|it| seek.found.get(it)).cloned();
            new.retain(|it| Some(&it.0) == here.as_ref());
            // The next one begins behind what stands there now.
            if let Some((place, text)) = new.first() {
                let after = place.start + text.encode_utf16().count();
                seek.found = std::iter::once(after..after).collect();
                seek.at = Some(0);
            }
        }
        if !new.is_empty() {
            editor.replace(&new);
            self.look_for_in(place);
            self.show_places(place);
        }
    }

    // ---- what it looks like ----

    pub(super) fn seek_bar(&self, place: &Where) -> Option<Element> {
        let theme = &self.theme;
        let (seek, can_replace) = match place {
            Where::File(path) => {
                let document = self.document(path)?;
                (document.seek.as_ref()?, document.can_be_changed())
            }
            Where::Comparison(entity) => (self.comparison(entity)?.seek.as_ref()?, false),
        };
        let own = || place.clone();
        let mut text = typed(theme, &seek.wanted.text, self.say("查找", "Find"));
        text.focused = seek.in_field == Some(false);
        let here = own();
        text.changed = Some(hears(move |desk: &mut Self, text: String| {
            desk.change_seek(&here, |it| {
                it.wanted.text = text;
                it.at = None;
            });
        }));
        let mut with = typed(theme, &seek.with, self.say("替换成", "Replace with"));
        with.focused = seek.in_field == Some(true);
        let here = own();
        with.changed = Some(hears(move |desk: &mut Self, text: String| {
            if let Some(seek) = desk.seek(&here) {
                seek.with = text;
            }
        }));
        for (field, is_with) in [(&mut text, false), (&mut with, true)] {
            let here = own();
            field.blurred = Some(hears(move |desk: &mut Self, ()| {
                if let Some(seek) = desk.seek(&here) {
                    if seek.in_field == Some(is_with) {
                        seek.in_field = None;
                    }
                }
            }));
            let here = own();
            field.key = Some(Rc::new(move |key| {
                let here = here.clone();
                match key {
                    Key::Enter { .. } if is_with => {
                        super::enter(move |desk| desk.replace_found(&here, false));
                    }
                    Key::Enter { shift, .. } => super::enter(move |desk| {
                        desk.step_found(&here, if shift { -1 } else { 1 });
                    }),
                    Key::Down => super::enter(move |desk| desk.step_found(&here, 1)),
                    Key::Up => super::enter(move |desk| desk.step_found(&here, -1)),
                    Key::Tab | Key::BackTab => super::enter(move |desk| {
                        if let Some(seek) = desk.seek(&here).filter(|it| it.replaces) {
                            seek.in_field = Some(!is_with);
                        }
                    }),
                    Key::Escape => super::enter(move |desk| desk.close_seek(&here)),
                    _ => return false,
                }
                true
            }));
        }
        let told = match (seek.wrong, seek.wanted.text.is_empty(), seek.at) {
            (true, ..) => self.say("表达式不对", "No expression").to_owned(),
            (_, true, _) => String::new(),
            (_, _, Some(at)) => format!("{}/{}", at + 1, seek.count()),
            _ => self.say("没有找到", "Not found").into(),
        };
        type Turn = fn(&mut Wanted);
        let ways: [(&str, bool, &'static str, Turn); 3] = [
            (
                "Aa",
                seek.wanted.case,
                self.say("区分大小写", "Match case"),
                |it| it.case = !it.case,
            ),
            (
                "ab|",
                seek.wanted.word,
                self.say("全字匹配", "Whole words"),
                |it| it.word = !it.word,
            ),
            (
                ".*",
                seek.wanted.regex,
                self.say("正则表达式", "Regular expression"),
                |it| it.regex = !it.regex,
            ),
        ];
        let ways = ways.into_iter().map(|(sign, pressed, hint, turn)| {
            let here = own();
            let sign = words(sign, 11.0, theme.muted_foreground).medium();
            self.small_toggle(sign, pressed, hint, move |desk| {
                desk.change_seek(&here, |it| turn(&mut it.wanted));
            })
        });
        let framed = |inner: Element| {
            row([inner])
                .grow()
                .height(26.0)
                .pad_x(8.0)
                .radius(6.0)
                .border(theme.border)
                .background(theme.background)
        };
        let step = |sign: &str, hint: &'static str, by: isize| {
            let here = own();
            self.small_symbol(sign, hint, move |desk| desk.step_found(&here, by))
        };
        let (fold, close) = (own(), own());
        let arrow = if seek.replaces {
            "chevron.down"
        } else {
            "chevron.right"
        };
        let fold = can_replace.then(|| {
            self.small_symbol(arrow, self.say("替换", "Replace"), move |desk| {
                if let Some(seek) = desk.seek(&fold) {
                    seek.replaces = !seek.replaces;
                }
            })
        });
        let found = [
            framed(row([field(text).name("find")]).grow().gap(2.0)),
            row(ways).gap(2.0),
            words(told, 12.0, theme.muted_foreground)
                .name("found")
                .min_width(48.0),
            step("chevron.up", self.say("上一处", "Previous"), -1),
            step("chevron.down", self.say("下一处", "Next"), 1),
            self.small_symbol("xmark", self.say("关闭查找", "Close"), move |desk| {
                desk.close_seek(&close);
            }),
        ];
        let mut lines = vec![row(fold.into_iter().chain(found)).gap(4.0)];
        if seek.replaces && can_replace {
            let (one, all) = (own(), own());
            let small = |title: &'static str, act| {
                button(theme, title, Kind::Secondary, act)
                    .height(26.0)
                    .pad_x(9.0)
            };
            lines.push(
                row([
                    row([]).width(24.0),
                    framed(field(with).name("replace with")),
                    small(
                        self.say("替换", "Replace"),
                        on(move |desk| desk.replace_found(&one, false)),
                    )
                    .name("replace one"),
                    small(
                        self.say("全部替换", "Replace all"),
                        on(move |desk| desk.replace_found(&all, true)),
                    ),
                ])
                .gap(4.0),
            );
        }
        Some(
            column(lines)
                .key("seek")
                .name("seek")
                .gap(5.0)
                .width(470.0)
                .padding(6.0)
                .radius(9.0)
                .border(theme.border)
                .background(theme.popover)
                .shadow()
                .place(Some(8.0), Some(18.0), None, None),
        )
    }
}
