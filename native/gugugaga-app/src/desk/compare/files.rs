//! The files of a comparison beside what changed in them, folder by folder.

use gugugaga_kit::element::*;
use gugugaga_kit::list::{Landing, List, Place, RowHeight};
use gugugaga_kit::theme::Theme;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use super::page::{counts, Row};
use super::Comparison;
use crate::desk::brought::FileIcons;
use crate::desk::folders::{tree, Leaf};
use crate::desk::home::split;
use crate::desk::parts::*;
use crate::desk::side::Change;
use crate::desk::Desk;

pub(super) const WIDE: f64 = 240.0;
const LINE: f64 = 25.0;
const STEP: f64 = 12.0;

/// What the user did with the list of files.
#[derive(Default)]
pub struct Shelf {
    /// Whether it is shown, once somebody has said so.
    shown: Option<bool>,
    text: String,
    folded: HashSet<String>,
    place: Rc<RefCell<Option<Place>>>,
}

impl Comparison {
    /// The file whose changes are at the top of what is in sight.
    fn file_on_top(&self, rows: &[Row]) -> Option<usize> {
        let place = self.place.borrow();
        // Rows this high leave only the one on top.
        let row = place.as_ref().and_then(|it| it.row_at(0.0, f64::MAX));
        rows.get(row?).map(Row::file)
    }
}

impl Desk {
    pub(super) fn shows_shelf(&self, comparison: &Comparison) -> bool {
        let usual = self.settings["combinedDiffFileTreeVisibleByDefault"] == true;
        comparison.source.path().is_none() && comparison.shelf.shown.unwrap_or(usual)
    }

    pub(super) fn toggle_shelf(&mut self, entity: &str) {
        let shown = self
            .comparison(entity)
            .is_some_and(|it| self.shows_shelf(it));
        if let Some(comparison) = self.comparison_mut(entity) {
            comparison.shelf.shown = Some(!shown);
        }
        // The next one begins as this one was left.
        self.change_settings(serde_json::json!({
            "combinedDiffFileTreeVisibleByDefault": !shown,
        }));
    }

    /// Brings what changed in a file into sight.
    fn go_to_difference(&mut self, entity: &str, at: usize) {
        if let Some(comparison) = self.comparison_mut(entity) {
            if let Some(file) = comparison.files.get_mut(at).filter(|it| it.folded) {
                file.folded = false;
                comparison.change();
            }
        }
        let rows = self.difference_rows(entity);
        let row = rows.iter().find(|it| it.is_head_of(at));
        if let (Some(comparison), Some(row)) = (self.comparison_mut(entity), row) {
            comparison.show(row, Landing::Top);
            // The last ones do not get all the way up, but are meant all the same.
            comparison.top = Some(at);
        }
    }

    /// The list was moved, which only matters when another file is on top.
    pub(super) fn difference_moved(&mut self, entity: &str) {
        let rows = self.difference_rows(entity);
        let Some(comparison) = self.comparison_mut(entity) else {
            return;
        };
        let top = comparison.file_on_top(&rows);
        let is_same = std::mem::replace(&mut comparison.top, top) == top;
        self.unchanged = is_same;
    }

    pub(super) fn shelf(&self, comparison: &Comparison) -> Element {
        let theme = &self.theme;
        let shelf = &comparison.shelf;
        let entity = || comparison.entity.clone();
        let mut text = typed(theme, &shelf.text, self.say("筛选文件", "Filter files"));
        text.size = 12.5;
        let own = entity();
        text.changed = Some(hears(move |desk: &mut Self, text: String| {
            if let Some(comparison) = desk.comparison_mut(&own) {
                comparison.shelf.text = text;
            }
        }));
        let own = entity();
        text.key = Some(Rc::new(move |key| {
            let own = own.clone();
            if key != Key::Escape {
                return false;
            }
            crate::desk::enter(move |desk| {
                if let Some(comparison) = desk.comparison_mut(&own) {
                    comparison.shelf.text.clear();
                }
                desk.want_keys();
            });
            true
        }));
        let wanted: Vec<String> = shelf
            .text
            .to_lowercase()
            .split_whitespace()
            .map(ToOwned::to_owned)
            .collect();
        let fits = |change: &Change| {
            let path = change.path.to_lowercase();
            wanted.iter().all(|it| path.contains(it))
        };
        let files = comparison.files.iter().enumerate();
        let shown: Vec<(usize, Change)> = files
            .filter(|it| fits(&it.1.change))
            .map(|(at, it)| (at, it.change.clone()))
            .collect();
        let leaves = tree(shown.iter().map(|it| it.1.path.as_str()), |it| {
            wanted.is_empty() && shelf.folded.contains(it)
        });
        let view = ShelfView {
            theme: theme.clone(),
            icons: Rc::clone(&self.icons),
            entity: entity(),
            folded: shelf.folded.clone(),
            viewed: Default::default(),
            top: comparison.top.or(Some(0)),
            shown,
            leaves: Rc::new(leaves),
        };
        let keys = Rc::clone(&view.leaves);
        let count = keys.len();
        let list = list(List {
            margin: 2.0,
            place: Some(Rc::clone(&shelf.place)),
            ..List::new(
                count,
                RowHeight::Exactly(LINE),
                move |at| match &keys[at] {
                    Leaf::Folder { path, .. } => format!("folder {path}"),
                    Leaf::File { at, .. } => format!("file {at}"),
                },
                move |at| view.row(at),
            )
        });
        let search = row([
            icon("magnifyingglass", 11.0, theme.muted_foreground),
            field(text).name("filter files"),
        ])
        .gap(6.0)
        .height(26.0)
        .pad_x(8.0)
        .radius(6.0)
        .border(theme.border)
        .background(theme.background);
        column([
            row([search.grow()]).pad(6.0, 8.0, 4.0, 8.0),
            list.name("compared files"),
        ])
        .width(WIDE)
        .background(theme.sidebar)
    }

    fn fold_on_shelf(&mut self, entity: &str, path: &str) {
        if let Some(comparison) = self.comparison_mut(entity) {
            let folded = &mut comparison.shelf.folded;
            if !folded.remove(path) {
                folded.insert(path.to_owned());
            }
        }
    }
}

struct ShelfView {
    theme: Theme,
    icons: Rc<FileIcons>,
    entity: String,
    folded: HashSet<String>,
    /// Those that were ticked off.
    viewed: HashSet<String>,
    top: Option<usize>,
    /// The files that fit, and which one of all each of them is.
    shown: Vec<(usize, Change)>,
    leaves: Rc<Vec<Leaf>>,
}

impl ShelfView {
    fn row(&self, at: usize) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let Some(leaf) = self.leaves.get(at) else {
            return space();
        };
        let entity = self.entity.clone();
        let inner = match leaf {
            Leaf::Folder {
                path, name, depth, ..
            } => {
                let is_folded = self.folded.contains(path);
                let arrow = if is_folded {
                    "chevron.right"
                } else {
                    "chevron.down"
                };
                let own = path.clone();
                row([
                    row([]).width(*depth as f64 * STEP),
                    row([icon(arrow, 9.0, quiet).semibold()])
                        .width(10.0)
                        .justify(Align::Center),
                    self.icons.folder(theme, path, !is_folded, 12.0),
                    words(name, 12.5, quiet).grow(),
                ])
                .name(format!("compared folder {path}"))
                .on_click(on(move |desk| desk.fold_on_shelf(&entity, &own)))
            }
            Leaf::File { at, depth } => {
                let Some((place, change)) = self.shown.get(*at) else {
                    return space();
                };
                let place = *place;
                let mut parts = vec![
                    row([]).width(*depth as f64 * STEP + 16.0),
                    self.icons.file(theme, &change.path, 12.0),
                    words(split(&change.path).1, 12.5, change.sign.color(theme)).grow(),
                ];
                if self.viewed.contains(&change.path) {
                    parts.push(icon("checkmark", 10.0, quiet));
                }
                parts.extend(counts(
                    theme,
                    change.added.unwrap_or(0),
                    change.removed.unwrap_or(0),
                ));
                row(parts)
                    .name(format!("compared {}", change.path))
                    .hint(change.path.clone())
                    .background_if(self.top == Some(place), theme.accent)
                    .on_click(on(move |desk| desk.go_to_difference(&entity, place)))
            }
        };
        let inner = inner
            .gap(5.0)
            .height(LINE)
            .grow()
            .pad(0.0, 7.0, 0.0, 6.0)
            .radius(6.0)
            .hover(theme.accent.alpha(0.5));
        row([inner]).height(LINE).pad_x(4.0)
    }
}
