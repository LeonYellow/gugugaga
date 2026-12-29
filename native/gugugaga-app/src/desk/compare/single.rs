//! What changed in one file, in an editor: the text as it is now, and between its lines those that are
//! gone. Where that is the file itself, and no older state of it, one can write in it.

use gugugaga_kit::editor::{
    shown, Between, Editor, Height, Listener, Look, Run, Spot, Stay, Tint, Zone,
};
use gugugaga_kit::element::*;
use gugugaga_kit::menu::Item;
use gugugaga_kit::native::Native;
use gugugaga_kit::theme::{Rgba, Theme};
use std::rc::Rc;
use std::sync::Arc;

use super::lines::{Difference, Opened, Piece};
use super::notes::Writing;
use super::page::{strength, LinesView, GAP};
use super::{Body, Comparison, Note, Source, ONE};
use crate::desk::chat::quotes::{place, Quote, QUOTE};
use crate::desk::editor::{language, Document};
use crate::desk::parts::*;
use crate::desk::seeking::Where;
use crate::desk::side::{Area, Sign};
use crate::desk::Desk;

/// The same thing, and not only one that is like it.
struct Same<T>(Rc<T>);

impl<T> PartialEq for Same<T> {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// Everything that decides what stands between the lines.
#[derive(PartialEq)]
struct Dress {
    difference: Same<Difference>,
    editor: Same<Editor>,
    opened: Opened,
    notes: Arc<Vec<Note>>,
    writing: Option<Writing>,
    look: Look,
    sides: bool,
    /// Nothing is left of the text, so the one before is shown.
    gone: bool,
    folds: bool,
    chinese: bool,
}

/// The editors of a comparison, as long as somebody looks at it.
#[derive(Default)]
pub struct Single {
    /// The text before, beside the one after.
    left: Option<Rc<Editor>>,
    /// The text after, unless that is a file which is open.
    right: Option<Rc<Editor>>,
    dress: Option<Dress>,
    /// The round of the open file that is compared right now.
    counting: Option<u64>,
    /// Where the user was when they looked away.
    stay: Option<Stay>,
    /// The first change was shown.
    began: bool,
}

impl Single {
    /// Nobody looks at it any more.
    pub fn rest(&mut self) {
        let stay = self.right.as_ref().map(|it| it.stay());
        *self = Self {
            stay: stay.or(self.stay),
            began: self.began,
            ..Self::default()
        };
    }
}

/// A colour that lies on the background of code, as one that hides what is below it.
pub fn solid(theme: &Theme, color: Rgba) -> Rgba {
    Rgba {
        rgb: color.over(theme.editor.rgb),
        alpha: 1.0,
    }
}

/// How lines that are gone are drawn.
struct Gone {
    view: Rc<LinesView>,
    /// Stands for the colours and the font.
    look: String,
    /// Where the text begins, and how wide a letter is.
    beside: f64,
    letter: f64,
}

/// How many letters wide a line is at most. Those that are not plain can be wider than one.
fn columns(text: &str) -> usize {
    let wide = |it: char| match it {
        '\t' => 4,
        ' '..='~' => 1,
        _ => 3,
    };
    text.chars().map(wide).sum()
}

/// Stands for a text. Two that differ hardly ever have the same.
fn stamp(parts: &[&str]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut hasher);
    hasher.finish().max(1)
}

impl Comparison {
    /// The editor of the text after, when it is not that of an open file.
    pub fn own_editor(&self) -> Option<Rc<Editor>> {
        self.single.right.clone()
    }

    fn difference(&self) -> Option<&Rc<Difference>> {
        match &self.files.first()?.body {
            Body::Text(difference) if self.source.path().is_some() => Some(difference),
            _ => None,
        }
    }
}

impl Desk {
    // ---- which file it is ----

    /// The file a comparison shows as it is on the disk, so that one can write in it.
    pub(in crate::desk) fn compared_file(&self, entity: &str) -> Option<String> {
        let Source::Open {
            area,
            path: Some(path),
        } = Source::read(entity)?
        else {
            return None;
        };
        let known = self.comparison(entity).map(|it| it.home.clone());
        let home = known.or_else(|| self.home_named(entity.split_once(ONE)?.0))?;
        let changes = &self.repo(&home).filter(|it| it.known)?.changes;
        let mut own = changes.iter().filter(|it| it.path == path);
        let is_there =
            own.all(|it| it.sign != Sign::Deleted && it.conflict.is_none() && !it.is_repo);
        (area != Some(Area::Staged) && is_there).then(|| home.path(&path))
    }

    /// What the comparison is called that a file shows between its own lines.
    pub(super) fn contrast_name(&self, document: &Document) -> Option<String> {
        if !document.contrast {
            return None;
        }
        let home = self.repo_around(&document.home, &document.path);
        let source = Source::Open {
            area: None,
            path: Some(home.inside(&document.path)?.to_owned()),
        };
        Some(source.write(&self.name_of(&home)))
    }

    pub(in crate::desk) fn contrast_of(&self, path: &str) -> Option<&Comparison> {
        let document = self.document(path).filter(|it| it.contrast)?;
        self.comparison(&self.contrast_name(document)?)
    }

    /// The comparison that is shown in the editor of an open file.
    fn shown_in(&self, path: &str) -> Option<&Comparison> {
        let holder = self.holder_of(path)?;
        match holder.kind.as_str() {
            "diff" => self.comparison(&holder.entity),
            _ => self.contrast_of(path),
        }
    }

    /// The open file whose editor a comparison is shown in.
    pub(super) fn edited(&self, comparison: &Comparison) -> Option<&Document> {
        let path = comparison.home.path(comparison.source.path()?);
        let shown = self.shown_in(&path)?;
        let document = self.document(&path).filter(|it| it.can_be_changed());
        document.filter(|_| shown.entity == comparison.entity)
    }

    fn single_editor(&self, comparison: &Comparison) -> Option<Rc<Editor>> {
        let edited = self.edited(comparison);
        edited.map_or_else(|| comparison.own_editor(), |it| it.editor().cloned())
    }

    // ---- keeping up ----

    /// Makes what it takes to show what changed in one file.
    pub(super) fn follow_single(&mut self, entity: &str) {
        let Some(comparison) = self.comparison(entity) else {
            return;
        };
        let Some(file) = comparison
            .files
            .first()
            .filter(|_| comparison.source.path().is_some())
        else {
            return;
        };
        let (path, area) = (file.change.path.clone(), file.change.area);
        if matches!(file.body, Body::Waiting) {
            return self.read_difference(entity, &path, area);
        }
        let edited = self
            .edited(comparison)
            .and_then(|it| Some((it.round, it.text(), it.editor()?)));
        if let (Some((round, text, editor)), Some(difference)) = (edited, comparison.difference()) {
            // Those of a text that is shown already come a moment after it changed.
            let shown = comparison.single.dress.as_ref();
            let is_shown = shown.is_some_and(|it| Rc::ptr_eq(&it.editor.0, editor));
            if file.round.is_none() && text.as_ref() == Some(&difference.after) {
                if let Some(file) = self
                    .comparison_mut(entity)
                    .and_then(|it| it.file(&path, area))
                {
                    file.round = Some(round);
                }
            } else if file.round != Some(round) && !is_shown {
                self.compare_text(entity);
            }
        }
        self.dress(entity);
    }

    /// The text of an open file has changed, and with it what differs.
    pub(in crate::desk) fn compare_text_of(&mut self, path: &str) {
        if let Some(entity) = self.shown_in(path).map(|it| it.entity.clone()) {
            self.compare_text(&entity);
        }
    }

    fn compare_text(&mut self, entity: &str) {
        let Some(comparison) = self.comparison(entity) else {
            return;
        };
        let (Some(difference), Some(document)) = (comparison.difference(), self.edited(comparison))
        else {
            return;
        };
        let (round, Some(now)) = (document.round, document.text()) else {
            return;
        };
        if comparison.single.counting == Some(round) {
            return;
        }
        let change = &comparison.files[0].change;
        let (path, area) = (change.path.clone(), change.area);
        let (before, language) = (Arc::clone(&difference.before), language(&path, &now));
        if let Some(comparison) = self.comparison_mut(entity) {
            comparison.single.counting = Some(round);
        }
        let entity = entity.to_owned();
        self.aside(
            move |_| Difference::new(before, now, &language),
            move |desk, made| {
                if let Some(comparison) = desk.comparison_mut(&entity) {
                    comparison.single.counting = None;
                }
                let body = Body::Text(Rc::new(made));
                desk.show_difference(&entity, &path, area, (body, Some(round)));
                desk.keep_caret_in_sight(&entity);
            },
        );
    }

    /// The line somebody writes in is not left out, even when it is as it was before again.
    fn keep_caret_in_sight(&mut self, entity: &str) {
        let Some(comparison) = self.comparison(entity) else {
            return;
        };
        let editor = self.edited(comparison).and_then(Document::editor);
        let line = editor
            .filter(|it| it.has_keyboard())
            .map(|it| it.caret().line - 1);
        let (Some(line), Some(difference)) = (line, comparison.difference().cloned()) else {
            return;
        };
        let Some(comparison) = self.comparison_mut(entity) else {
            return;
        };
        let opened = &mut comparison.files[0].opened;
        if let Some((part, way)) = difference.reaching(line, opened) {
            opened.insert(part, way);
        }
    }

    pub(in crate::desk) fn shows_sides(&self) -> bool {
        self.settings["diffDefaultView"] == "side-by-side"
    }

    /// Between two changes only a few lines are shown.
    pub(super) fn folds_gaps(&self) -> bool {
        self.settings["diffCollapseUnchangedRegions"] != false
    }

    fn compared_look(&self, sides: bool) -> Look {
        Look {
            // Lines that are gone go on in the next one, so those that are there do as well.
            wraps: !sides || self.settings["diffWordWrap"] == true,
            minimap: false,
            sticky: false,
            folds: false,
            vim: false,
            ..self.editor_look()
        }
    }

    /// Says what stands between the lines, unless nothing about that is new.
    fn dress(&mut self, entity: &str) {
        let sides = self.shows_sides();
        let Some(comparison) = self.comparison(entity) else {
            return;
        };
        let Some(difference) = comparison.difference().map(Rc::clone) else {
            return;
        };
        let edited = self.edited(comparison);
        let (round, path) = (
            comparison.files[0].round,
            comparison.files[0].change.path.clone(),
        );
        if edited.is_some_and(|it| round != Some(it.round)) {
            // It says nothing of a text that was changed since.
            return;
        }
        let dressed = edited.map(|it| it.dressed.clone());
        let whole = edited.map(|it| it.path.clone());
        let look = self.compared_look(sides);
        let gone = edited.is_none() && !sides && difference.after.is_empty();
        let right = match edited.and_then(Document::editor).cloned() {
            Some(editor) => editor,
            None if gone => self.compared_side(entity, false, &difference.before, &look),
            None => self.compared_side(entity, false, &difference.after, &look),
        };
        let left = sides.then(|| self.compared_side(entity, true, &difference.before, &look));
        let Some(comparison) = self.comparison(entity) else {
            return;
        };
        let dress = Dress {
            difference: Same(Rc::clone(&difference)),
            editor: Same(Rc::clone(&right)),
            opened: comparison.files[0].opened.clone(),
            notes: self.notes_of(&comparison.home),
            writing: comparison.writing.clone(),
            look,
            sides,
            gone,
            folds: self.folds_gaps(),
            chinese: self.chinese,
        };
        let is_on = dressed.is_none_or(|it| it.is_some_and(|it| it.0 == entity));
        if is_on && comparison.single.dress.as_ref() == Some(&dress) {
            return;
        }
        let takes_notes = !gone && !matches!(comparison.source, Source::Commit { .. });
        if left.is_none() {
            // Before it wraps its lines, or each would be measured for the other side.
            right.part();
        }
        right.style(dress.look.clone());
        right.set_picks(takes_notes);
        let look = &dress.look;
        let gone = Gone {
            view: Rc::new(self.lines_view(comparison, Rc::default(), 0.0)),
            look: format!("{path} {} {} {:?}", look.size, look.font, look.background),
            beside: right.beside(),
            letter: right.letter(),
        };
        let made = self.between(comparison, &dress, &path, &gone);
        right.show_between(made.right.0, made.right.1);
        if let Some(left) = &left {
            left.style(dress.look.clone());
            left.show_between(made.left.0, made.left.1);
            let blank = solid(&self.theme, self.theme.muted.alpha(0.35));
            Editor::pair(left, &right, made.runs, blank);
        }
        let mut stay = None;
        let mut begins = false;
        if let Some(comparison) = self.comparison_mut(entity) {
            comparison.single.dress = Some(dress);
            stay = comparison.single.stay.take();
            // Whoever is in a file already stays there.
            let is_own = !matches!(comparison.source, Source::Open { area: None, .. });
            begins = !std::mem::replace(&mut comparison.single.began, true) && is_own;
        }
        if let Some(document) = whole.and_then(|it| self.document_mut(&it)) {
            document.dressed = Some((entity.to_owned(), round.unwrap_or(0)));
        }
        let first = difference.stretches().find(|it| !it.is_same);
        if let Some(stay) = stay {
            right.come_back(stay);
        } else if let (true, Some(first)) = (begins, first) {
            right.go_to(Spot {
                line: first.new.start + 1,
                column: 1,
                length: 0,
            });
        }
        self.look_for_in(&Where::Comparison(entity.to_owned()));
    }

    /// An editor in which one can only read.
    fn compared_side(
        &mut self,
        entity: &str,
        is_left: bool,
        text: &str,
        look: &Look,
    ) -> Rc<Editor> {
        let known = self.comparison(entity).and_then(|it| {
            let single = &it.single;
            if is_left { &single.left } else { &single.right }.clone()
        });
        if let Some(editor) = known {
            if editor.text() != text {
                editor.renew(text);
            }
            return editor;
        }
        let own = || entity.to_owned();
        let (focused, menu, opened, noted) = (own(), own(), own(), own());
        let listener = Listener {
            focused: Some(Rc::new(move |on| {
                let entity = focused.clone();
                if on {
                    crate::desk::enter(move |desk| desk.comparison_focused(&entity));
                }
            })),
            menu: Some(Rc::new(move |x, y| {
                let entity = menu.clone();
                crate::desk::enter(move |desk| {
                    desk.open_compared_menu(&entity, is_left, x, y);
                });
            })),
            opened: Some(Rc::new(move |line| {
                let entity = opened.clone();
                crate::desk::enter(move |desk| desk.open_gap_at(&entity, is_left, line));
            })),
            number: Some(Rc::new(move |first, last| {
                let entity = noted.clone();
                crate::desk::enter(move |desk| desk.note_in_comparison(&entity, (first, last)));
            })),
            ..Listener::default()
        };
        let editor = Editor::new(self.main, look.clone(), listener);
        let comparison = self.comparison(entity);
        let path = comparison
            .and_then(|it| it.source.path())
            .unwrap_or_default();
        editor.load(text, &language(path, text));
        editor.set_editable(false);
        if let Some(comparison) = self.comparison_mut(entity) {
            let single = &mut comparison.single;
            let side = if is_left {
                &mut single.left
            } else {
                &mut single.right
            };
            *side = Some(Rc::clone(&editor));
        }
        editor
    }

    /// Everything that stands between the lines of either text.
    fn between(&self, comparison: &Comparison, dress: &Dress, path: &str, look: &Gone) -> Made {
        let theme = &self.theme;
        let difference = &dress.difference.0;
        let strength = strength(theme);
        let (green, red) = (theme.git_added, theme.git_deleted);
        let mut made = Made::default();
        if dress.gone {
            let all = difference.stretches().map(|it| Tint {
                lines: it.old.clone(),
                color: red.alpha(strength),
                sign: "−",
            });
            made.right.0.tints = all.collect();
            return made;
        }
        let mut zones: Vec<(usize, u8, Zone)> = Vec::new();
        let folds = dress.folds && difference.is_different();
        for stretch in difference.stretches() {
            made.runs.push(Run {
                left: stretch.old.clone(),
                right: stretch.new.clone(),
            });
            if stretch.is_same {
                let gap = if folds {
                    difference.gap(stretch.part, &dress.opened)
                } else {
                    0..0
                };
                if gap.is_empty() {
                    continue;
                }
                let of = |start: usize| start + gap.start..start + gap.end;
                let (old, new) = (of(stretch.old.start), of(stretch.new.start));
                let back = solid(theme, theme.info.alpha(0.07));
                let zone = |line: usize, element: Element| Zone {
                    key: format!("gap {}", stretch.part),
                    line,
                    height: Height::Fixed(GAP),
                    back: Some(back),
                    stamp: 0,
                    element: shown(element.background(back)),
                };
                let row = self.gap_row(comparison, 0, stretch.part, gap.len());
                let (ours, theirs) = if dress.sides {
                    (row, gugugaga_kit::element::row([]))
                } else {
                    (gugugaga_kit::element::row([]), row)
                };
                made.left.1.push(zone(old.end, ours));
                zones.push((new.end, 2, zone(new.end, theirs)));
                made.left.0.hidden.push(old);
                made.right.0.hidden.push(new);
                continue;
            }
            for (lines, color, sign, side) in [
                (&stretch.old, red, "−", &mut made.left.0),
                (&stretch.new, green, "+", &mut made.right.0),
            ] {
                if !lines.is_empty() {
                    side.tints.push(Tint {
                        lines: lines.clone(),
                        color: color.alpha(strength),
                        sign,
                    });
                }
            }
            if dress.sides {
                continue;
            }
            for piece in difference.gone(stretch.part) {
                let line = stretch.new.start;
                zones.push((line, 3, self.gone_zone(difference, line, piece, look)));
            }
        }
        let marked = |places: &[std::ops::Range<usize>], color: Rgba| {
            let all = places.iter().cloned();
            all.map(|it| (it, color.alpha(strength * 1.9))).collect()
        };
        made.left.0.words = marked(&difference.words.0, red);
        made.right.0.words = marked(&difference.words.1, green);
        self.note_zones(
            comparison,
            path,
            look.beside,
            &made.right.0.hidden,
            &mut zones,
        );
        zones.sort_by_key(|it| (it.0, it.1));
        made.right.1 = zones.into_iter().map(|it| it.2).collect();
        made
    }

    /// Lines that are gone, above the one that came after them.
    fn gone_zone(
        &self,
        difference: &Rc<Difference>,
        line: usize,
        piece: Piece,
        look: &Gone,
    ) -> Zone {
        let theme = &self.theme;
        let lines = difference.lines(&piece);
        let first = lines.first().and_then(|it| it.old).unwrap_or(0);
        let texts: Vec<&str> = lines.iter().map(|it| it.text).collect();
        let widest = texts.iter().map(|it| columns(it)).max().unwrap_or(0);
        let height = Height::From {
            width: look.beside + (widest + 1) as f64 * look.letter,
            height: texts.len() as f64 * look.view.line,
        };
        let own = format!("{first} {} {}", look.beside, look.look);
        let (stamp, back) = (
            stamp(&[own.as_str(), &texts.join("\n")]),
            theme.git_deleted.alpha(strength(theme)),
        );
        let (view, all) = (Rc::clone(&look.view), Rc::clone(difference));
        let (beside, below) = (look.beside, theme.editor);
        Zone {
            key: format!("gone {first}"),
            line,
            height,
            back: Some(solid(theme, back)),
            stamp,
            element: Rc::new(move || column([view.gone(&all, &piece, beside)]).background(below)),
        }
    }

    fn note_zones(
        &self,
        comparison: &Comparison,
        path: &str,
        beside: f64,
        hidden: &[std::ops::Range<usize>],
        zones: &mut Vec<(usize, u8, Zone)>,
    ) {
        if matches!(comparison.source, Source::Commit { .. }) {
            return;
        }
        let theme = &self.theme;
        // A line that is left out has its notes above what says so.
        let below = |line: usize| {
            let mut gaps = hidden.iter();
            let gap = gaps.find(|it| it.contains(&line.saturating_sub(1)) && line > 0);
            gap.map_or(line, |it| it.end)
        };
        let mut add = |line: usize, rank: u8, key: String, element: Element| {
            let line = below(line);
            let framed = column([element]).max_width(760.0 + beside);
            zones.push((
                line,
                rank,
                Zone {
                    key,
                    line,
                    height: Height::Own,
                    back: None,
                    stamp: 0,
                    element: shown(
                        framed
                            .pad(6.0, 14.0, 6.0, beside + 4.0)
                            .background(theme.editor),
                    ),
                },
            ));
        };
        let writing = comparison.writing.as_ref().filter(|it| it.path == path);
        let notes = self.notes_of(&comparison.home);
        for note in notes.iter().filter(|it| it.path == path) {
            if writing.is_none_or(|it| it.note.as_ref() != Some(&note.id)) {
                let is_away = below(note.line) != note.line;
                let card = self.note_card(comparison, note, is_away);
                add(note.line, 0, format!("note {}", note.id), card);
            }
        }
        if let Some(writing) = writing {
            let field = self.note_field(comparison);
            add(writing.line, 1, "writing".into(), field);
        }
    }

    // ---- what the user does ----

    /// What is called when somebody wants to write about lines of a file: its comparison, and its path
    /// in there.
    pub(in crate::desk) fn note_place(&self, path: &str) -> Option<(String, String)> {
        let comparison = self.shown_in(path)?;
        let inside = comparison.source.path()?;
        Some((comparison.entity.clone(), inside.to_owned()))
    }

    pub(in crate::desk) fn note_in_document(&mut self, id: u64, lines: (usize, usize)) {
        let document = self.documents.iter().find(|it| it.has_id(id));
        let place = document.and_then(|it| self.note_place(&it.path));
        if let Some((entity, path)) = place {
            self.begin_note(&entity, &path, lines);
        }
    }

    fn note_in_comparison(&mut self, entity: &str, lines: (usize, usize)) {
        let comparison = self.comparison(entity);
        let path = comparison
            .and_then(|it| it.source.path())
            .map(ToOwned::to_owned);
        if let Some(path) = path {
            self.begin_note(entity, &path, lines);
        }
    }

    /// Lines that were left out had to be shown in the editor of a file.
    pub(in crate::desk) fn lines_shown(&mut self, id: u64, line: usize) {
        let document = self.documents.iter().find(|it| it.has_id(id));
        let place = document.and_then(|it| self.note_place(&it.path));
        if let Some((entity, _)) = place {
            self.open_gap_at(&entity, false, line);
        }
    }

    fn open_gap_at(&mut self, entity: &str, is_left: bool, line: usize) {
        let part = self
            .comparison(entity)
            .and_then(Comparison::difference)
            .and_then(|it| {
                let mut all = it.stretches();
                all.find(|it| if is_left { &it.old } else { &it.new }.contains(&line))
            })
            .map(|it| it.part);
        if let Some(part) = part {
            self.open_gap(entity, 0, part, super::Gap::All);
        }
    }

    /// Goes to the next change. False when this is no comparison of a single file.
    pub(super) fn step_single(&mut self, entity: &str, by: isize) -> bool {
        let Some(comparison) = self.comparison(entity) else {
            return false;
        };
        let (Some(difference), Some(editor)) =
            (comparison.difference(), self.single_editor(comparison))
        else {
            return false;
        };
        let here = editor.caret().line;
        let changed = difference.stretches().filter(|it| !it.is_same);
        let lines: Vec<usize> = changed.map(|it| it.new.start + 1).collect();
        let next = if by > 0 {
            lines.iter().find(|it| **it > here).or(lines.first())
        } else {
            let mut before = lines.iter().rev();
            before.find(|it| **it < here).or(lines.last())
        };
        if let Some(line) = next {
            editor.go_to(Spot {
                line: *line,
                column: 1,
                length: 0,
            });
        }
        true
    }

    fn comparison_focused(&mut self, entity: &str) {
        let tabs = self.workspace.as_ref().and_then(|it| self.rooms.get(it));
        let mut tabs = tabs.into_iter().flat_map(|it| it.tabs.values());
        let tab = tabs.find(|it| it.kind == "diff" && it.entity == entity);
        if let Some(tab) = tab.map(|it| it.id.clone()) {
            self.tab_focused(&tab);
        }
    }

    /// What is selected where one can only read.
    pub(in crate::desk) fn quote_of_comparison(&self) -> Option<Quote> {
        let file = self.current_file();
        let comparison = self
            .current_comparison()
            .or_else(|| self.contrast_of(&file?))?;
        let sides = [&comparison.single.left, &comparison.single.right];
        let mut sides = sides.into_iter().flatten();
        let editor = sides.find(|it| it.has_keyboard())?;
        let text = editor.selected();
        let (first, last) = editor.selected_lines();
        let path = comparison.source.path()?;
        (!text.trim().is_empty()).then(|| Quote {
            language: Some(language(path, &text)),
            source: place(path, first, last),
            text,
        })
    }

    fn open_compared_menu(&mut self, entity: &str, is_left: bool, x: f64, y: f64) {
        let Some(comparison) = self.comparison(entity) else {
            return;
        };
        let single = &comparison.single;
        let side = if is_left { &single.left } else { &single.right };
        let Some(editor) = side.clone() else { return };
        let act = |zh, en, what: &'static str, keys: &str| -> Item {
            let (title, editor) = (self.say(zh, en), Rc::clone(&editor));
            let act = gugugaga_kit::menu::act(title, move || editor.act(what));
            act.shortcut(keys).into()
        };
        let mut items = vec![
            act("复制", "Copy", "copy", "⌘C"),
            act("全选", "Select All", "selectAll", "⌘A"),
        ];
        if editor.caret().length > 0 {
            items.extend(self.command_items(&["", QUOTE]));
        }
        items.extend(self.command_items(&["", "editor.find"]));
        if let Some(path) = comparison.source.path() {
            let whole = comparison.home.path(path);
            let title = self.say("打开文件", "Open the File");
            let open = item(title, move |desk| desk.open_file(&whole));
            items.push(open.symbol("doc.text").into());
        }
        self.outside.push(Box::new(move || {
            gugugaga_kit::menu::open(&items, &editor.view(), x, y);
        }));
    }

    // ---- what it looks like ----

    /// The editors, with what is looked for in them.
    pub(in crate::desk) fn single_view(&self, comparison: &Comparison, width: f64) -> Element {
        let Some(editor) = self
            .single_editor(comparison)
            .filter(|_| comparison.single.dress.is_some())
        else {
            return column([spinner(16.0)])
                .align(Align::Center)
                .justify(Align::Center);
        };
        let edited = self.edited(comparison);
        let place = match edited {
            Some(document) => Where::File(document.path.clone()),
            None => Where::Comparison(comparison.entity.clone()),
        };
        let name = if edited.is_some() { "editor" } else { "after" };
        let shown: Rc<dyn Native> = editor;
        let right = native(shown).name(name);
        let sides = match comparison
            .single
            .left
            .clone()
            .filter(|_| self.shows_sides())
        {
            Some(left) => {
                let left: Rc<dyn Native> = left;
                let half = (width - 1.0) / 2.0;
                row([
                    column([native(left).name("before")]).width(half),
                    upright_line(self.theme.border),
                    column([right]).grow(),
                ])
                .stretch()
            }
            None => column([right]),
        };
        column([sides.grow()]).with_some(self.seek_bar(&place))
    }

    /// Whether what changed in one file can be shown in an editor.
    pub(super) fn is_single(&self, comparison: &Comparison) -> bool {
        comparison.difference().is_some()
    }
}

/// What stands between the lines of the text before and of the one after, and which of them belong
/// together.
#[derive(Default)]
struct Made {
    left: (Between, Vec<Zone>),
    right: (Between, Vec<Zone>),
    runs: Vec<Run>,
}
