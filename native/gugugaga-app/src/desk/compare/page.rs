//! What a comparison looks like: every file with a line of its own, and below it what changed there.

use gugugaga_kit::code::{shaded, Reader};
use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use gugugaga_kit::menu::Item;
use gugugaga_kit::theme::{Rgba, Theme};
use std::rc::Rc;

use super::hits::{Found, Hit};
use super::lines::{Block, Difference, Kind as Of, Opened, Piece, Shown};
use super::{Body, Comparison, Gap, Note, Source};
use crate::backend::now;
use crate::desk::chat::moment;
use crate::desk::chat::quotes::{place, quoting, Quote, QUOTE};
use crate::desk::home::{split, Home};
use crate::desk::model::Tab;
use crate::desk::parts::*;
use crate::desk::seeking::Where;
use crate::desk::side::Area;
use crate::desk::Desk;

const BAR: f64 = 34.0;
const HEAD: f64 = 34.0;
pub(super) const GAP: f64 = 26.0;
/// How wide a digit of a line's number is, and the room for the sign after it.
const SIGN: f64 = 16.0;

/// A colour lies so strongly behind lines that changed.
pub(super) fn strength(theme: &Theme) -> f32 {
    if theme.dark {
        0.15
    } else {
        0.13
    }
}

/// What stands in one row, of which file.
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    About,
    Title(&'static str, usize),
    File,
    Waiting,
    Said(String),
    Pictures,
    Block(Block),
    Note(String),
    Writing,
    End,
}

/// Something that stands below a line, by the number that has in the new text or in the old one.
struct Aside {
    line: usize,
    is_old: bool,
    /// Its line is gone, so it stands at the end.
    is_lost: bool,
    key: String,
    what: What,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    file: usize,
    what: What,
    /// Something in it is not as it was.
    pub is_change: bool,
    pub key: String,
}

impl Row {
    pub(super) fn file(&self) -> usize {
        self.file
    }

    pub(super) fn is_head_of(&self, file: usize) -> bool {
        self.file == file && self.what == What::File
    }
}

impl Comparison {
    /// Whether something that was found is in a row.
    pub(super) fn holds(&self, row: &Row, hit: &Hit) -> bool {
        let Some(Body::Text(difference)) = self.files.get(row.file).map(|it| &it.body) else {
            return false;
        };
        let holds = |piece: &Piece| {
            let lines = difference.lines(piece);
            lines.iter().any(|it| {
                let number = if hit.is_new { it.new } else { it.old };
                number == Some(hit.line) && (hit.is_new || it.kind == Of::Removed)
            })
        };
        row.file == hit.file
            && match &row.what {
                What::Block(Block::Lines(pieces)) => pieces.iter().any(holds),
                What::Block(Block::Sides(left, right)) => {
                    let side = if hit.is_new { right } else { left };
                    side.as_ref().is_some_and(holds)
                }
                _ => false,
            }
    }
}

impl Desk {
    /// Everything a comparison shows, from top to bottom.
    pub(super) fn difference_rows(&self, entity: &str) -> Rc<Vec<Row>> {
        let Some(comparison) = self.comparison(entity) else {
            return Rc::default();
        };
        let mut known = comparison.rows.borrow_mut();
        let rows = known.get_or_insert_with(|| Rc::new(self.make_rows(comparison)));
        Rc::clone(rows)
    }

    fn make_rows(&self, comparison: &Comparison) -> Vec<Row> {
        let sides = self.shows_sides();
        let folds = self.folds_gaps();
        let is_one = comparison.source.path().is_some();
        let notes = self.notes_of(&comparison.home);
        let takes_notes = !matches!(comparison.source, Source::Commit { .. });
        let mut rows = Vec::new();
        let mut last = None;
        if comparison.about.is_some() && !is_one {
            rows.push(Row {
                file: 0,
                what: What::About,
                is_change: false,
                key: "about".into(),
            });
        }
        for (at, file) in comparison.files.iter().enumerate() {
            let change = &file.change;
            let own = format!("{:?} {}", change.area, change.path);
            let mut add = |what: What, is_change: bool, key: &str| {
                rows.push(Row {
                    file: at,
                    what,
                    is_change,
                    key: format!("{key} {own}"),
                });
            };
            if let (Source::Open { .. }, false) = (&comparison.source, is_one) {
                let title = match (&change.conflict, change.area) {
                    (Some(_), _) => self.say("冲突", "Conflicts"),
                    (_, Area::Staged) => self.say("已暂存", "Staged"),
                    _ => self.say("未暂存", "Not Staged"),
                };
                if last.replace(title) != Some(title) {
                    let of_it = comparison.files[at..].iter().filter(|it| {
                        let staged = it.change.area == Area::Staged;
                        it.change.conflict.is_some() == change.conflict.is_some()
                            && staged == (change.area == Area::Staged)
                    });
                    add(What::Title(title, of_it.count()), false, "title");
                }
            }
            if !is_one {
                add(What::File, false, "file");
            }
            if file.folded {
                continue;
            }
            let mut asides = if takes_notes {
                self.asides_of(comparison, &change.path, &notes)
            } else {
                Vec::new()
            };
            match &file.body {
                Body::Waiting => add(What::Waiting, false, "waiting"),
                Body::Refused(reason) => add(What::Said(reason.clone()), false, "said"),
                Body::Other(said) => add(What::Said((*said).into()), false, "said"),
                Body::Pictures(..) => add(What::Pictures, true, "pictures"),
                Body::Text(difference) => {
                    let writing = comparison.writing.as_ref();
                    let writing = writing.filter(|it| it.path == change.path);
                    // Lines that are still there have a number in the new text.
                    for aside in asides.iter_mut().filter(|it| it.is_old) {
                        if let Some(line) = difference.still(aside.line) {
                            (aside.line, aside.is_old) = (line, false);
                        }
                    }
                    let is_new = |it: &&Aside| !it.is_old && !it.is_lost;
                    let mut stops: Vec<usize> =
                        asides.iter().filter(is_new).map(|it| it.line).collect();
                    stops.extend(writing.map(|it| it.line));
                    let (new, old) = comparison.stops_of_hit(at);
                    stops.extend(new);
                    let mut old: Vec<usize> = old.into_iter().collect();
                    old.extend(asides.iter().filter(|it| it.is_old).map(|it| it.line));
                    let all: Opened;
                    let opened = if folds {
                        &file.opened
                    } else {
                        let parts = difference.stretches().map(|it| it.part);
                        all = parts.map(|it| (it, (usize::MAX / 4, 0))).collect();
                        &all
                    };
                    let blocks = difference.blocks(opened, sides, (&stops, &old));
                    if blocks.is_empty() {
                        let said = if change.old.is_some() {
                            self.say("只改了名字", "Only its name has changed")
                        } else {
                            self.say("内容没有变化", "Nothing in it has changed")
                        };
                        add(What::Said(said.into()), false, "said");
                    }
                    let mut told = Vec::new();
                    for (number, block) in blocks.into_iter().enumerate() {
                        let is_change = Difference::is_change(&block);
                        let (new, old) = last_lines(difference, &block);
                        add(What::Block(block), is_change, &format!("block {number}"));
                        let ends = |it: &&Aside| {
                            let line = if it.is_old { old } else { new };
                            !it.is_lost && line == Some(it.line)
                        };
                        for aside in asides.iter().filter(ends) {
                            add(aside.what.clone(), false, &aside.key);
                            told.push(aside.key.clone());
                        }
                        if writing.is_some_and(|it| Some(it.line) == new) {
                            add(What::Writing, false, "writing");
                        }
                    }
                    // A line somebody wrote about can be out of sight, or gone.
                    for aside in asides.iter().filter(|it| !told.contains(&it.key)) {
                        add(aside.what.clone(), false, &aside.key);
                    }
                }
            }
            add(What::End, false, "end");
        }
        rows
    }

    /// Everything that stands beside the lines of a file.
    fn asides_of(&self, comparison: &Comparison, path: &str, notes: &[Note]) -> Vec<Aside> {
        let changed = comparison.writing.as_ref().and_then(|it| it.note.as_ref());
        let own = notes.iter().filter(|it| it.path == path);
        let own = own.filter(|it| changed != Some(&it.id));
        own.map(|it| Aside {
            line: it.line,
            is_old: false,
            is_lost: false,
            key: it.id.clone(),
            what: What::Note(it.id.clone()),
        })
        .collect()
    }

    /// The list of what changed, with the files beside it.
    pub(in crate::desk) fn compared_files(
        &self,
        comparison: &Comparison,
        area: (f64, f64),
    ) -> Element {
        let theme = &self.theme;
        let rows = self.difference_rows(&comparison.entity);
        let place = Where::Comparison(comparison.entity.clone());
        let shelf = self.shows_shelf(comparison).then(|| self.shelf(comparison));
        let list = self.difference_list(comparison, rows, area, shelf.is_some());
        let list = column([list]).with_some(self.seek_bar(&place));
        match shelf {
            Some(shelf) => row([shelf, upright_line(theme.border), list.grow()]).stretch(),
            None => list,
        }
    }

    pub(in crate::desk) fn comparison_page(&self, tab: &Tab, area: (f64, f64)) -> Element {
        let theme = &self.theme;
        let Some(comparison) = self.comparison(&tab.entity) else {
            return space();
        };
        let said = |text: &str| {
            let text = words(text, 13.0, theme.muted_foreground).lines(3);
            column([text]).align(Align::Center).justify(Align::Center)
        };
        let content = if let Some(reason) = &comparison.refused {
            said(reason)
        } else if !comparison.known {
            column([spinner(16.0)])
                .align(Align::Center)
                .justify(Align::Center)
        } else if comparison.files.is_empty() {
            said(self.say("没有改动", "Nothing has changed"))
        } else if self.is_single(comparison) {
            self.single_view(comparison, area.0)
        } else {
            self.compared_files(comparison, area)
        };
        let mut parts = vec![self.comparison_bar(comparison)];
        parts.extend(self.edited(comparison).and_then(|it| self.trouble_bar(it)));
        parts.push(content.grow());
        column(parts)
            .key(format!("comparison-{}", tab.id))
            .background(theme.editor)
    }

    /// Goes through what changed, and says how it is shown.
    pub(in crate::desk) fn comparison_tools(&self, comparison: &Comparison) -> Vec<Element> {
        let quiet = self.theme.muted_foreground;
        let mut parts = vec![
            self.small_symbol(
                "chevron.up",
                self.say("上一处改动", "Previous change"),
                |desk| desk.step_difference(-1),
            ),
            self.small_symbol(
                "chevron.down",
                self.say("下一处改动", "Next change"),
                |desk| desk.step_difference(1),
            ),
        ];
        let turns = |setting: &'static str, on: bool| {
            move |desk: &mut Self| desk.change_settings(serde_json::json!({ setting: !on }))
        };
        let folds = self.folds_gaps();
        parts.push(self.small_toggle(
            icon("ellipsis.rectangle", 12.0, quiet),
            folds,
            self.say("收起没有变化的行", "Leave out what has not changed"),
            turns("diffCollapseUnchangedRegions", folds),
        ));
        let sides = self.shows_sides();
        parts.push(self.small_toggle(
            icon("rectangle.split.2x1", 12.0, quiet),
            sides,
            self.say("左右并排", "Side by side"),
            Self::toggle_sides,
        ));
        if sides && self.is_single(comparison) {
            let wraps = self.settings["diffWordWrap"] == true;
            parts.push(self.small_toggle(
                icon("arrow.turn.down.left", 12.0, quiet),
                wraps,
                self.say("长行换行", "Wrap long lines"),
                turns("diffWordWrap", wraps),
            ));
        }
        parts
    }

    fn comparison_bar(&self, comparison: &Comparison) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let files = &comparison.files;
        let entity = comparison.entity.clone();
        let sum = |of: fn(&crate::desk::side::Change) -> Option<u64>| {
            files.iter().filter_map(|it| of(&it.change)).sum::<u64>()
        };
        let mut parts = Vec::new();
        if comparison.source.path().is_none() {
            let own = entity.clone();
            parts.push(self.small_toggle(
                icon("sidebar.left", 12.0, quiet),
                self.shows_shelf(comparison),
                self.say("文件列表", "List of files"),
                move |desk| desk.toggle_shelf(&own),
            ));
        }
        if let Some(path) = comparison.source.path() {
            let (folder, name) = split(path);
            let folder = if folder.is_empty() {
                String::new()
            } else {
                format!("{} › ", folder.replace('/', " › "))
            };
            let title = vec![span(folder), span(name).color(theme.foreground)];
            parts.push(spans(title, 12.0, quiet).shrink());
            let of = match &comparison.source {
                Source::Open {
                    area: Some(Area::Staged),
                    ..
                } => Some(self.say("已暂存", "Staged").to_owned()),
                Source::Branch { base, .. } => Some(format!("← {base}")),
                Source::Commit { id, .. } => Some(id.chars().take(7).collect()),
                Source::Open { .. } | Source::Pull { .. } => None,
            };
            parts.extend(of.map(|it| words(it, 12.0, quiet)));
            let same = files.first().and_then(|it| match &it.body {
                Body::Text(difference) if !difference.is_different() => Some(difference),
                _ => None,
            });
            if let Some(difference) = same {
                let said = match files[0].change.old {
                    Some(_) => self.say("只改了名字", "Only its name has changed"),
                    None if difference.after.is_empty() => self.say("空文件", "An empty file"),
                    None => self.say("没有改动", "Nothing has changed"),
                };
                parts.push(words(said, 12.0, quiet));
            }
        } else {
            let count = files.len();
            let title = if self.chinese {
                format!("{count} 个文件")
            } else {
                format!("{count} file{}", if count == 1 { "" } else { "s" })
            };
            parts.push(words(title, 12.0, quiet));
        }
        parts.extend(counts(theme, sum(|it| it.added), sum(|it| it.removed)));
        parts.push(space());
        let all_notes = self.notes_of(&comparison.home);
        let unsent = all_notes.iter().filter(|it| !it.sent).count();
        if !all_notes.is_empty() {
            let home_send = comparison.home.clone();
            let home_menu = comparison.home.clone();
            if unsent > 0 {
                let label = if self.chinese {
                    format!("发送 {unsent} 条笔记")
                } else {
                    format!("Send {unsent} Note{}", if unsent == 1 { "" } else { "s" })
                };
                parts.push(
                    button(
                        theme,
                        &label,
                        Kind::Primary,
                        on(move |desk| desk.send_notes(&home_send, None)),
                    )
                    .height(24.0),
                );
            }
            let notes_hint = self.say("评审笔记操作", "Review notes");
            parts.push(
                row([icon("note.text", 12.0, quiet)])
                    .name(notes_hint)
                    .hint(notes_hint)
                    .justify(Align::Center)
                    .size(24.0, 22.0)
                    .radius(5.0)
                    .hover(theme.accent)
                    .opens(menu(move |desk| {
                        let (h_send, h_copy, h_clear) =
                            (home_menu.clone(), home_menu.clone(), home_menu.clone());
                        let total = desk.notes_of(&h_send).len();
                        let fresh = desk.notes_of(&h_send).iter().filter(|it| !it.sent).count();
                        vec![
                            item(
                                desk.say("发送未发笔记给 Agent", "Send Unsent Notes to Agent"),
                                move |desk| desk.send_notes(&h_send, None),
                            )
                            .symbol("paperplane")
                            .enabled(fresh > 0)
                            .into(),
                            item(
                                desk.say("复制所有笔记", "Copy All Notes"),
                                move |desk| {
                                    let all = desk.notes_of(&h_copy);
                                    gugugaga_kit::clipboard::write(&super::notes::told(&all));
                                    let msg = desk.say("已复制所有笔记", "All notes copied").into();
                                    desk.tell(msg, None);
                                },
                            )
                            .symbol("doc.on.doc")
                            .enabled(total > 0)
                            .into(),
                            Item::Line,
                            item(
                                desk.say("清除所有笔记", "Clear All Notes"),
                                move |desk| desk.drop_notes(&h_clear, |_| true),
                            )
                            .symbol("trash")
                            .enabled(total > 0)
                            .into(),
                        ]
                    })),
            );
        }
        parts.extend(self.comparison_tools(comparison));
        if comparison.source.path().is_none() {
            let folded = files.iter().all(|it| it.folded);
            let (sign, hint) = if folded {
                (
                    "rectangle.expand.vertical",
                    self.say("全部展开", "Expand all"),
                )
            } else {
                (
                    "rectangle.compress.vertical",
                    self.say("全部折叠", "Collapse all"),
                )
            };
            parts.push(self.small_symbol(sign, hint, move |desk| {
                desk.fold_all_differences(&entity, !folded);
            }));
        } else if let Some(path) = comparison.source.path() {
            let own = comparison.home.path(path);
            let hint = self.say("打开文件", "Open the file");
            parts.push(self.small_symbol("doc.text", hint, move |desk| desk.open_file(&own)));
        }
        row(parts)
            .key("comparison bar")
            .gap(8.0)
            .height(BAR)
            .pad(0.0, 10.0, 0.0, 14.0)
    }

    fn difference_list(
        &self,
        comparison: &Comparison,
        rows: Rc<Vec<Row>>,
        area: (f64, f64),
        has_shelf: bool,
    ) -> Element {
        let shelf = if has_shelf {
            super::files::WIDE + 1.0
        } else {
            0.0
        };
        let area = (area.0 - shelf, area.1);
        let view = self.lines_view(comparison, Rc::clone(&rows), area.0);
        let line = view.line;
        // Everything that is not lines is drawn at once; there is little of it.
        let drawn: Vec<Option<Element>> = rows
            .iter()
            .map(|it| match &it.what {
                What::Block(Block::Lines(_) | Block::Sides(..)) | What::Waiting => None,
                _ => Some(self.plain_row(comparison, it, area.0)),
            })
            .collect();
        let drawn = std::cell::RefCell::new(drawn);
        let (keys, guesses) = (Rc::clone(&rows), Rc::clone(&rows));
        let guess = move |at: usize| match &guesses[at].what {
            What::Block(Block::Lines(pieces)) => {
                let count: usize = pieces.iter().map(Piece::count).sum();
                count as f64 * line
            }
            What::Block(Block::Sides(left, right)) => {
                let count = |it: &Option<Piece>| it.as_ref().map_or(0, Piece::count);
                count(left).max(count(right)) as f64 * line
            }
            What::Block(Block::Gap { .. }) => GAP,
            What::File | What::Title(..) => HEAD,
            What::Pictures => 260.0,
            What::End => 14.0,
            _ => 44.0,
        };
        let own = comparison.entity.clone();
        let reveal = comparison.reveal.as_ref().map(|(steps, key)| {
            let row = rows.iter().position(|it| it.key == *key);
            (*steps, row.unwrap_or(rows.len()))
        });
        let mut files = comparison.files.iter();
        list(List {
            place: Some(Rc::clone(&comparison.place)),
            reveal,
            landing: comparison.landing,
            loads: files.any(|it| it.asked && matches!(it.body, Body::Waiting)),
            moves: has_shelf.then(|| hears(move |desk: &mut Self, ()| desk.difference_moved(&own))),
            ..List::new(
                rows.len(),
                RowHeight::Near(Rc::new(guess)),
                move |at| keys[at].key.clone(),
                move |at| {
                    let made = drawn.borrow_mut()[at].take();
                    made.unwrap_or_else(|| view.row(at))
                },
            )
        })
        .name("differences")
    }

    /// What it takes to draw lines of a comparison.
    pub(super) fn lines_view(
        &self,
        comparison: &Comparison,
        rows: Rc<Vec<Row>>,
        width: f64,
    ) -> LinesView {
        let look = self.editor_look();
        let files = comparison.files.iter();
        let bodies = files.map(|it| match &it.body {
            Body::Text(difference) => Some(Rc::clone(difference)),
            _ => None,
        });
        LinesView {
            theme: self.theme.clone(),
            size: look.size,
            line: (look.size * 1.55).round(),
            font: look.font.as_str().into(),
            width,
            entity: comparison.entity.clone(),
            paths: comparison
                .files
                .iter()
                .map(|it| (it.change.path.clone(), it.change.area))
                .collect(),
            bodies: bodies.collect(),
            takes_notes: !matches!(comparison.source, Source::Commit { .. }),
            rows,
            chinese: self.chinese,
            quotes: self.keymap.of(QUOTE),
            found: comparison.found(),
        }
    }

    /// A row that is not made of lines.
    fn plain_row(&self, comparison: &Comparison, row_of: &Row, width: f64) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let inset = 14.0;
        match &row_of.what {
            What::About => self.about_commit(comparison),
            What::Title(title, count) => row([
                words(*title, 12.0, quiet).medium(),
                words(count.to_string(), 12.0, quiet),
            ])
            .gap(6.0)
            .height(HEAD)
            .pad(6.0, inset, 0.0, inset),
            What::File => self.file_head(comparison, row_of.file),
            What::Said(text) => {
                row([words(text, 12.5, quiet).lines(3)]).pad(8.0, inset, 8.0, inset + 18.0)
            }
            What::Pictures => {
                let Some(Body::Pictures(before, after)) =
                    comparison.files.get(row_of.file).map(|it| &it.body)
                else {
                    return space();
                };
                let room = ((width - 60.0) / 2.0).clamp(80.0, 420.0);
                let side =
                    |title: &str, picture: &Option<Rc<gugugaga_kit::thumb::Thumb>>, color| {
                        let shown = match picture {
                            Some(it) => thumb(Rc::clone(it), room, 320.0).radius(4.0).clip(),
                            None => words("—", 13.0, quiet),
                        };
                        column([words(title, 11.5, color), shown]).gap(6.0)
                    };
                row([
                    side(self.say("之前", "Before"), before, theme.git_deleted),
                    side(self.say("之后", "After"), after, theme.git_added),
                ])
                .align(Align::Start)
                .gap(20.0)
                .pad(10.0, inset, 12.0, inset + 18.0)
            }
            What::Block(Block::Gap { part, lines }) => {
                self.gap_row(comparison, row_of.file, *part, lines.len())
            }
            What::Note(id) => {
                let notes = self.notes_of(&comparison.home);
                match notes.iter().find(|it| it.id == *id) {
                    Some(note) => column([self.note_card(comparison, note, false)])
                        .max_width(760.0)
                        .pad(6.0, inset, 6.0, 56.0),
                    None => space(),
                }
            }
            What::Writing => {
                let field = self.note_field(comparison);
                column([field]).max_width(760.0).pad(6.0, inset, 6.0, 56.0)
            }
            What::End => row([]).height(14.0),
            What::Waiting | What::Block(_) => space(),
        }
    }

    fn about_commit(&self, comparison: &Comparison) -> Element {
        let theme = &self.theme;
        let Some(about) = &comparison.about else {
            return space();
        };
        let when = moment(self.chinese, about.at, now());
        let mut parts = vec![
            words(&about.subject, 15.0, theme.foreground)
                .semibold()
                .lines(3),
            words(
                format!("{} · {when}", about.author),
                12.5,
                theme.muted_foreground,
            ),
        ];
        if !about.message.is_empty() {
            parts.push(words(&about.message, 13.0, theme.foreground).lines(0));
        }
        column(parts).gap(6.0).pad(10.0, 14.0, 10.0, 14.0)
    }

    fn file_head(&self, comparison: &Comparison, at: usize) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let Some(file) = comparison.files.get(at) else {
            return space();
        };
        let change = &file.change;
        let (folder, name) = split(&change.path);
        let arrow = if file.folded {
            "chevron.right"
        } else {
            "chevron.down"
        };
        let entity = || comparison.entity.clone();
        let mut parts = vec![
            row([icon(arrow, 9.0, quiet).semibold()])
                .width(10.0)
                .justify(Align::Center),
            words(change.sign.letter(), 12.0, change.sign.color(theme)).medium(),
            self.icons.file(theme, &change.path, 12.0),
            words(name, 13.0, theme.foreground).medium(),
        ];
        let from = change.old.as_ref().map(|it| format!("← {it}"));
        parts.push(words(from.unwrap_or_else(|| folder.to_owned()), 12.0, quiet).grow());
        parts.extend(counts(
            theme,
            change.added.unwrap_or(0),
            change.removed.unwrap_or(0),
        ));
        {
            let whole = comparison.home.path(&change.path);
            let hint = self.say("打开文件", "Open the file");
            parts.push(self.small_symbol("doc.text", hint, move |desk| desk.open_file(&whole)));
        }
        if matches!(comparison.source, Source::Open { .. }) {
            let (home, own) = (comparison.home.clone(), change.clone());
            if change.area != Area::Staged {
                let (home, own) = (home.clone(), own.clone());
                let hint = self.say("丢弃改动", "Discard changes");
                parts.push(
                    self.small_symbol("arrow.uturn.backward", hint, move |desk| {
                        desk.discard_changes(&home, vec![own.clone()]);
                    }),
                );
            }
            let stages = change.area != Area::Staged;
            let (sign, hint) = if stages {
                ("plus", self.say("暂存", "Stage"))
            } else {
                ("minus", self.say("取消暂存", "Unstage"))
            };
            parts.push(self.small_symbol(sign, hint, move |desk| {
                desk.stage(&home, std::slice::from_ref(&own), stages);
            }));
        }
        let (own, path) = (entity(), change.path.clone());
        let home = comparison.home.clone();
        let is_here = true;
        let head = row(parts)
            .name(format!("changed {}", change.path))
            .gap(7.0)
            .height(HEAD - 4.0)
            .grow()
            .pad(0.0, 8.0, 0.0, 10.0)
            .radius(7.0)
            .background(theme.muted.alpha(if theme.dark { 0.55 } else { 0.8 }))
            .hover(theme.accent)
            .on_click(on(move |desk| desk.fold_difference(&own, at)));
        let head = if is_here {
            head.on_menu(menu(move |desk| desk.changed_menu(&home, &path)))
        } else {
            head
        };
        row([head]).pad(2.0, 8.0, 2.0, 8.0)
    }

    pub(in crate::desk) fn changed_menu(&self, home: &Home, path: &str) -> Vec<Item> {
        let whole = home.path(path);
        let (open, show, copied, short) =
            (whole.clone(), whole.clone(), whole.clone(), path.to_owned());
        let mut items = vec![
            item(self.say("打开文件", "Open the File"), move |desk| {
                desk.open_file(&open);
            })
            .symbol("doc.text")
            .into(),
            item(
                self.say("在文件列表里显示", "Show in the File List"),
                move |desk| desk.show_in_tree(&show),
            )
            .symbol("list.bullet.indent")
            .into(),
            Item::Line,
            item(self.say("复制路径", "Copy Path"), move |_| {
                gugugaga_kit::clipboard::write(&copied);
            })
            .symbol("doc.on.doc")
            .into(),
            item(
                self.say("复制相对路径", "Copy Relative Path"),
                move |_| {
                    gugugaga_kit::clipboard::write(&short);
                },
            )
            .into(),
        ];
        if self.takes_paths() {
            items.push(
                item(self.say("交给 Agent", "Give to the Agent"), move |desk| {
                    desk.hand_over(std::slice::from_ref(&whole));
                })
                .symbol("at")
                .into(),
            );
        }
        items
    }

    pub(super) fn gap_row(
        &self,
        comparison: &Comparison,
        file: usize,
        part: usize,
        count: usize,
    ) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let title = if self.chinese {
            format!("{count} 行没有变化")
        } else {
            format!("{count} unchanged lines")
        };
        let way = |sign: &str, hint: &'static str, how: Gap| {
            let entity = comparison.entity.clone();
            self.small_symbol(sign, hint, move |desk| {
                desk.open_gap(&entity, file, part, how);
            })
        };
        let entity = comparison.entity.clone();
        let mut parts = Vec::new();
        if count > super::MORE {
            parts.push(way(
                "chevron.down",
                self.say("往下多显示一些", "Show more below"),
                Gap::Down,
            ));
            parts.push(way(
                "chevron.up",
                self.say("往上多显示一些", "Show more above"),
                Gap::Up,
            ));
        } else {
            parts.push(row([]).width(24.0));
        }
        parts.push(
            words(&title, 12.0, quiet)
                .name("unchanged")
                .on_click(on(move |desk| desk.open_gap(&entity, file, part, Gap::All))),
        );
        row(parts)
            .gap(4.0)
            .height(GAP)
            .pad(0.0, 14.0, 0.0, 8.0)
            .background(theme.info.alpha(0.07))
    }
}

/// How many lines came and went.
pub fn counts(theme: &Theme, added: u64, removed: u64) -> Vec<Element> {
    let mut all = Vec::new();
    if added > 0 {
        all.push(words(format!("+{added}"), 12.0, theme.git_added));
    }
    if removed > 0 {
        all.push(words(format!("−{removed}"), 12.0, theme.git_deleted));
    }
    all
}

/// The numbers the last line of a block has in the new text and in the old one.
fn last_lines(difference: &Difference, block: &Block) -> (Option<usize>, Option<usize>) {
    let new = |piece: &Piece| difference.lines(piece).last().and_then(|it| it.new);
    let old = |piece: &Piece| difference.lines(piece).last().and_then(|it| it.old);
    match block {
        Block::Lines(pieces) => (
            pieces.iter().rev().find_map(new),
            pieces.last().and_then(old),
        ),
        Block::Sides(left, right) => (right.as_ref().and_then(new), left.as_ref().and_then(old)),
        Block::Gap { .. } => (None, None),
    }
}

/// What it takes to draw the lines in sight.
pub(super) struct LinesView {
    theme: Theme,
    size: f64,
    /// How high a line is.
    pub line: f64,
    font: Rc<str>,
    width: f64,
    entity: String,
    paths: Vec<(String, Area)>,
    bodies: Vec<Option<Rc<Difference>>>,
    takes_notes: bool,
    rows: Rc<Vec<Row>>,
    chinese: bool,
    /// The keys that quote what is selected.
    quotes: String,
    found: Rc<Found>,
}

impl LinesView {
    fn row(&self, at: usize) -> Element {
        let Some(shown) = self.rows.get(at) else {
            return space();
        };
        let file = shown.file;
        if shown.what == What::Waiting {
            // It is read as soon as it comes into sight.
            let (entity, (path, area)) = (self.entity.clone(), self.paths[file].clone());
            crate::desk::enter(move |desk| desk.read_difference(&entity, &path, area));
            return row([spinner(13.0)]).pad(12.0, 14.0, 12.0, 32.0);
        }
        let Some(difference) = self.bodies.get(file).and_then(Option::as_ref) else {
            return space();
        };
        match &shown.what {
            What::Block(Block::Lines(pieces)) => {
                let lines = pieces.iter().flat_map(|it| difference.lines(it));
                self.text(file, difference, lines.collect(), None)
            }
            What::Block(Block::Sides(left, right)) => {
                let side = |piece: &Option<Piece>, is_left: bool| {
                    let lines = piece.as_ref().map(|it| difference.lines(it));
                    let empty = self.theme.muted.alpha(0.35);
                    match lines {
                        Some(lines) => self.text(file, difference, lines, Some(is_left)),
                        None => row([]).background(empty),
                    }
                    .width((self.width - 1.0) / 2.0)
                };
                row([
                    side(left, true),
                    upright_line(self.theme.border),
                    side(right, false),
                ])
                .stretch()
            }
            _ => space(),
        }
    }

    /// Lines with their numbers. `side` is true for what was, false for what is, and none for both.
    fn text(
        &self,
        file: usize,
        difference: &Rc<Difference>,
        lines: Vec<Shown<'_>>,
        side: Option<bool>,
    ) -> Element {
        let theme = &self.theme;
        let path = &self.paths[file].0;
        let language = crate::desk::editor::language(path, "");
        let reader = Reader::of(&language);
        let digit = self.size * 0.6;
        let wide = (difference.lines.to_string().len().max(3) as f64 * digit).ceil();
        let (first, second) = (22.0 + wide, 22.0 + wide * 2.0 + 10.0);
        let end = if side.is_some() { first } else { second };
        let inset = end + SIGN + 8.0;
        let strength = strength(theme);
        let numbers: Vec<Option<usize>> = lines
            .iter()
            .map(|it| it.new.or_else(|| it.old.map(|old| difference.beside(old))))
            .collect();
        let paragraph = |line: &Shown<'_>| {
            let color = match line.kind {
                Of::Same => None,
                Of::Added => Some(theme.git_added),
                Of::Removed => Some(theme.git_deleted),
            };
            let sign = match line.kind {
                Of::Same => "",
                Of::Added => "+",
                Of::Removed => "−",
            };
            let number = |it: Option<usize>| it.map(|it| it.to_string()).unwrap_or_default();
            let mut notes = match side {
                Some(true) => vec![(first, number(line.old))],
                Some(false) => vec![(first, number(line.new))],
                None => vec![(first, number(line.old)), (second, number(line.new))],
            };
            notes.push((end + SIGN, sign.into()));
            let spans = self.spans(line, &reader, self.found_in(file, line));
            let mut paragraph = Paragraph::new(spans, self.size, self.line);
            paragraph.inset = inset;
            paragraph.code = Some(Rc::clone(&self.font));
            paragraph.margin = Some(Rc::new(Margin {
                back: color.map(|it| it.alpha(strength)),
                beside: color.map(|it| it.alpha(strength * 0.8)),
                notes,
                color: theme.muted_foreground.alpha(0.75),
            }));
            paragraph
        };
        let paragraphs: Vec<Paragraph> = lines.iter().map(paragraph).collect();
        let offer = self.offer(path, language, numbers.clone());
        let (entity, own) = (self.entity.clone(), path.clone());
        let picked = self.takes_notes.then(|| {
            hears(move |desk: &mut Desk, (first, last): (usize, usize)| {
                let number = |at: usize| numbers.get(at).copied().flatten();
                if let (Some(first), Some(last)) = (number(first), number(last)) {
                    desk.begin_note(&entity, &own, (first.min(last), last.max(first)));
                }
            })
        });
        rich(Rich {
            paragraphs: Rc::new(paragraphs),
            color: theme.foreground,
            links: theme.info,
            wraps: true,
            follow: None,
            picked,
            offer: Some(offer),
            menu: None,
        })
        .name("lines")
    }

    /// What can be done with lines that are selected, each of which has this number.
    fn offer(&self, path: &str, language: String, numbers: Vec<Option<usize>>) -> Offer {
        let path = path.to_owned();
        quoting(self.chinese, self.quotes.clone(), move |it| {
            let number = |at: usize| numbers.get(at).copied().flatten();
            let source = match (number(it.first), number(it.last)) {
                (Some(first), Some(last)) => place(&path, first, last.max(first)),
                _ => path.clone(),
            };
            Quote {
                text: it.text,
                source,
                language: Some(language.clone()),
            }
        })
    }

    /// Lines that are gone, as they stand between those of an editor whose text begins so far from the
    /// left.
    pub(super) fn gone(&self, difference: &Difference, piece: &Piece, inset: f64) -> Element {
        /// What an editor leaves free between its numbers and its text.
        const BESIDE: f64 = 14.0;
        let theme = &self.theme;
        let path = self
            .paths
            .first()
            .map(|it| it.0.clone())
            .unwrap_or_default();
        let language = crate::desk::editor::language(&path, "");
        let reader = Reader::of(&language);
        let lines = difference.lines(piece);
        let back = theme.git_deleted.alpha(strength(theme));
        let sign = inset - BESIDE + 3.0 + self.size * 0.92 * 0.6;
        let paragraph = |line: &Shown<'_>| {
            let number = line.old.map(|it| it.to_string()).unwrap_or_default();
            let mut paragraph =
                Paragraph::new(self.spans(line, &reader, Vec::new()), self.size, self.line);
            paragraph.inset = inset;
            paragraph.code = Some(Rc::clone(&self.font));
            paragraph.margin = Some(Rc::new(Margin {
                back: Some(back),
                beside: None,
                notes: vec![(inset - BESIDE, number), (sign, "−".into())],
                color: theme.muted_foreground.alpha(0.6),
            }));
            paragraph
        };
        let numbers = lines.iter().map(|it| it.old).collect();
        rich(Rich {
            paragraphs: Rc::new(lines.iter().map(paragraph).collect()),
            color: theme.foreground,
            links: theme.info,
            wraps: true,
            follow: None,
            picked: None,
            offer: Some(self.offer(&path, language, numbers)),
            menu: None,
        })
        .name("gone")
    }

    /// What is looked for in a line, with a colour for each place.
    fn found_in(&self, file: usize, line: &Shown<'_>) -> Vec<(std::ops::Range<usize>, Rgba)> {
        let is_new = line.kind != Of::Removed;
        let number = if is_new { line.new } else { line.old };
        let found = number.and_then(|it| self.found.get(&(file, is_new, it)));
        let color = |is_here: bool| {
            let strong = if is_here { 0.7 } else { 0.28 };
            self.theme.warning.alpha(strong)
        };
        let all = found.into_iter().flatten();
        all.map(|(place, is_here)| (place.clone(), color(*is_here)))
            .collect()
    }

    /// A line in the colours of its language, with the words marked in which it differs, and with what
    /// was found in it.
    fn spans(
        &self,
        line: &Shown<'_>,
        reader: &Reader,
        found: Vec<(std::ops::Range<usize>, Rgba)>,
    ) -> Vec<Span> {
        let theme = &self.theme;
        let strength = strength(theme);
        let mut colors = Vec::new();
        reader.line(line.text, line.within, |kind, range| {
            colors.push((range, theme.ink.shade(kind)));
        });
        let mark = match line.kind {
            Of::Removed => theme.git_deleted,
            _ => theme.git_added,
        };
        // Wherever something begins or ends, another stretch does.
        let mut cuts: Vec<usize> = vec![0, line.text.len()];
        cuts.extend(colors.iter().flat_map(|it| [it.0.start, it.0.end]));
        cuts.extend(line.words.iter().flat_map(|it| [it.start, it.end]));
        cuts.extend(found.iter().flat_map(|it| [it.0.start, it.0.end]));
        cuts.retain(|it| line.text.is_char_boundary(*it));
        cuts.sort_unstable();
        cuts.dedup();
        let mut all = Vec::with_capacity(cuts.len());
        for pair in cuts.windows(2) {
            let (from, to) = (pair[0], pair[1]);
            let own = colors
                .iter()
                .find(|it| it.0.start <= from && to <= it.0.end);
            let shade = own.map_or_else(Default::default, |it| it.1);
            let mut part = shaded(&line.text[from..to], shade);
            if line.words.iter().any(|it| it.start <= from && to <= it.end) {
                part.background = Some(mark.alpha(strength * 1.9));
            }
            let mut found = found.iter();
            if let Some((_, color)) = found.find(|it| it.0.start <= from && to <= it.0.end) {
                part.background = Some(*color);
            }
            all.push(part);
        }
        all
    }
}
