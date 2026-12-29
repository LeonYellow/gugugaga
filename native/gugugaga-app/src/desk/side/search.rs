//! Looks for files by their names, and for what is written in them, as soon as something is typed
//! above the list of files.

use gugugaga_kit::editor::Spot;
use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, Place, RowHeight};
use gugugaga_kit::theme::Theme;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use super::explorer::LINE;
use super::Page;
use crate::desk::brought::FileIcons;
use crate::desk::files::{Files, Opening};
use crate::desk::home::{split, Home};
use crate::desk::parts::*;
use crate::desk::Desk;

/// Whoever is still typing does not want to know yet.
const PAUSE: Duration = Duration::from_millis(170);
/// How many names are offered: at first, and when the user wants to see more.
const FEW: usize = 6;
const MANY: usize = 60;

/// A place where the text is.
#[derive(Clone, Debug, PartialEq)]
struct Hit {
    spot: Spot,
    /// Its line, without the gap before it, and where in that it is.
    line: String,
    at: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
struct Found {
    path: String,
    count: usize,
    hits: Vec<Hit>,
}

#[derive(Clone, Debug, PartialEq)]
enum Row {
    Title(&'static str, usize),
    Name(String),
    More(usize),
    File(usize),
    Hit(usize, usize),
    Said(String),
}

#[derive(Default)]
pub struct Search {
    text: String,
    case: bool,
    word: bool,
    regex: bool,
    /// Files to look in, and files to leave out, as patterns.
    within: String,
    without: String,
    filters: bool,
    /// The workspace that is searched, and the names of all files in it.
    workspace: String,
    names: Option<Files>,
    names_asked: bool,
    all_names: bool,
    found: Rc<Vec<Found>>,
    total: usize,
    cut: bool,
    refused: Option<String>,
    /// Which search is the latest, and which one the backend works at.
    round: u64,
    asked: Option<u64>,
    folded: HashSet<String>,
    at: Option<usize>,
    steps: u64,
    in_field: bool,
    place: Rc<RefCell<Option<Place>>>,
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The place in a text that is so many UTF-16 units from its beginning.
fn byte(text: &str, unit: usize) -> usize {
    let mut left = unit;
    for (at, letter) in text.char_indices() {
        if left == 0 {
            return at;
        }
        left = left.saturating_sub(letter.len_utf16());
    }
    text.len()
}

impl Hit {
    fn read(value: &Value) -> Option<Self> {
        let number = |name: &str| value[name].as_u64().map(|it| it as usize);
        let (line, column) = (number("line")?, number("column")?);
        let length = number("matchLength").unwrap_or(0);
        let whole = value["lineContent"].as_str().unwrap_or_default();
        // Of a long line only a part is given.
        let shown = number("displayColumn").unwrap_or(column) - 1;
        let gap = whole.len() - whole.trim_start().len();
        let start = byte(whole, shown);
        let end = start + byte(&whole[start..], length);
        // What is looked for can begin in the gap itself.
        let gap = gap.min(start);
        Some(Self {
            spot: Spot {
                line,
                column,
                length,
            },
            line: whole[gap..].trim_end().to_owned(),
            at: start - gap..end - gap,
        })
    }
}

impl Search {
    fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && !self.filters
    }

    fn rows(&self, chinese: bool) -> Vec<Row> {
        let say = |zh: &'static str, en: &'static str| if chinese { zh } else { en };
        let mut rows = Vec::new();
        let names = self.names.as_ref().filter(|_| self.within.is_empty());
        let names = names.map(|it| it.best(self.text.trim(), MANY));
        let names = names.filter(|_| !self.text.trim().is_empty());
        let names = names.unwrap_or_default();
        if !names.is_empty() {
            let count = names.len();
            let shown = if self.all_names || count <= FEW + 1 {
                count
            } else {
                FEW
            };
            rows.push(Row::Title(say("文件", "Files"), 0));
            rows.extend(names.into_iter().take(shown).map(Row::Name));
            if shown < count {
                rows.push(Row::More(count - shown));
            }
        }
        if let Some(refused) = &self.refused {
            rows.push(Row::Title(say("内容", "Contents"), 0));
            rows.push(Row::Said(refused.clone()));
        } else if !self.found.is_empty() {
            rows.push(Row::Title(say("内容", "Contents"), self.total));
            for (at, file) in self.found.iter().enumerate() {
                rows.push(Row::File(at));
                if !self.folded.contains(&file.path) {
                    rows.extend((0..file.hits.len()).map(|hit| Row::Hit(at, hit)));
                }
            }
            if self.cut {
                rows.push(Row::Said(
                    say(
                        "结果太多，后面的没有列出来",
                        "There is too much to show all of it",
                    )
                    .into(),
                ));
            }
        } else if self.asked.is_none() && !self.text.trim().is_empty() {
            let said = if rows.is_empty() {
                say("没有找到", "Nothing found")
            } else {
                say("没有文件里写着这些", "No file has this written in it")
            };
            rows.push(Row::Said(said.into()));
        }
        rows
    }
}

impl Desk {
    pub(super) fn searches_nothing(&self) -> bool {
        self.side.search.is_empty()
    }

    /// Everything about the search belongs to the workspace it began in.
    pub(super) fn follow_file_search(&mut self, home: &Home) {
        let search = &mut self.side.search;
        if search.workspace != home.workspace {
            let (text, round) = (std::mem::take(&mut search.text), search.round);
            let anew = !text.is_empty();
            *search = Search {
                text,
                round,
                case: search.case,
                word: search.word,
                regex: search.regex,
                workspace: home.workspace.clone(),
                ..Search::default()
            };
            if anew {
                self.search_files();
            }
        }
        let search = &mut self.side.search;
        if search.text.trim().is_empty() || search.names.is_some() || search.names_asked {
            return;
        }
        search.names_asked = true;
        let request = home.about(json!({ "rootPath": home.folder }));
        let home = home.clone();
        self.client
            .ask("fs:listFiles", vec![request], move |desk, found| {
                let search = &mut desk.side.search;
                search.names_asked = false;
                if search.workspace == home.workspace && !search.is_empty() {
                    let paths = serde_json::from_value(found.unwrap_or_default());
                    search.names = Some(Files::new(&home.folder, paths.unwrap_or_default()));
                }
            });
    }

    /// Files that came or went have to be found by their names too.
    pub(super) fn search_again(&mut self, home: &Home, events: &[Value]) {
        let search = &mut self.side.search;
        let is_new = |it: &Value| it["kind"] != "update";
        if search.workspace == home.workspace && events.iter().any(is_new) {
            search.names = None;
        }
    }

    /// Asks for what fits, once the user has stopped typing.
    fn search_files(&mut self) {
        let search = &mut self.side.search;
        search.round += 1;
        search.at = None;
        let round = search.round;
        if search.text.trim().is_empty() {
            search.found = Rc::default();
            (search.total, search.cut, search.refused, search.asked) = (0, false, None, None);
            return;
        }
        let before = search.asked.replace(round);
        self.later(PAUSE, move |desk| {
            if let Some(before) = before {
                let request = json!({ "requestToken": format!("desk-search-{before}") });
                desk.client.tell("fs:cancelSearch", request);
            }
            let search = &desk.side.search;
            if search.round != round {
                return;
            }
            let Some(home) = desk.home_of(&search.workspace) else {
                return;
            };
            let request = home.about(json!({
                "rootPath": home.folder, "query": search.text, "caseSensitive": search.case,
                "wholeWord": search.word, "useRegex": search.regex,
                "includePattern": search.within.trim(), "excludePattern": search.without.trim(),
                "requestToken": format!("desk-search-{round}"),
            }));
            desk.client
                .ask("fs:search", vec![request], move |desk, answer| {
                    desk.files_found(round, answer);
                });
        });
    }

    fn files_found(&mut self, round: u64, answer: Result<Value, String>) {
        let wrong = self.say("这个正则表达式不对", "This is no regular expression");
        let search = &mut self.side.search;
        if search.round != round {
            return;
        }
        search.asked = None;
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                search.found = Rc::default();
                let is_expression = search.regex && error.contains("regex");
                search.refused = Some(if is_expression { wrong.into() } else { error });
                return;
            }
        };
        search.refused = None;
        let files = answer["files"].as_array().into_iter().flatten();
        let files = files.filter_map(|it| {
            Some(Found {
                path: it["relativePath"].as_str()?.to_owned(),
                count: it["matchCount"].as_u64().unwrap_or(0) as usize,
                hits: it["matches"]
                    .as_array()?
                    .iter()
                    .filter_map(Hit::read)
                    .collect(),
            })
        });
        search.found = Rc::new(files.collect());
        search.total = answer["totalMatches"].as_u64().unwrap_or(0) as usize;
        search.cut = answer["truncated"] == true;
    }

    // ---- what the user does ----

    pub(in crate::desk) fn open_file_search(&mut self) {
        let picked = self.picked_text().or_else(|| self.picked_in_terminal());
        self.show_side_page(Page::Files);
        self.side.has_keys = false;
        let search = &mut self.side.search;
        search.in_field = true;
        // What is selected is mostly what one wants to find elsewhere.
        if let Some(picked) = picked.filter(|it| *it != search.text) {
            search.text = picked;
            self.search_files();
        }
    }

    pub(super) fn start_file_search(&mut self, letters: &str) {
        self.side.has_keys = false;
        let search = &mut self.side.search;
        search.text = letters.to_owned();
        search.in_field = true;
        self.search_files();
    }

    pub(super) fn search_in(&mut self, folder: &str) {
        self.side.has_keys = false;
        let search = &mut self.side.search;
        search.within = format!("{folder}/");
        (search.filters, search.in_field) = (true, true);
        self.search_files();
    }

    /// Back to the list of files, with nothing looked for.
    pub(super) fn end_file_search(&mut self) {
        let search = &mut self.side.search;
        (search.filters, search.in_field, search.all_names) = (false, false, false);
        search.text.clear();
        search.within.clear();
        search.without.clear();
        search.folded.clear();
        // There can be many.
        search.names = None;
        self.search_files();
    }

    fn step_search(&mut self, by: isize) {
        let rows = self.side.search.rows(self.chinese);
        let search = &mut self.side.search;
        let can = |at: &usize| matches!(rows[*at], Row::Name(_) | Row::Hit(..));
        let next = if by > 0 {
            let from = search.at.map_or(0, |it| it + 1);
            (from..rows.len()).find(can)
        } else {
            let to = search.at.unwrap_or(0).min(rows.len());
            (0..to).rev().find(can)
        };
        if next.is_some() {
            search.at = next;
            search.steps += 1;
        }
    }

    /// Goes to one of the results. The first one is meant when none was chosen.
    fn go_to_result(&mut self, at: Option<usize>, stays: bool) {
        let rows = self.side.search.rows(self.chinese);
        let first = || {
            rows.iter()
                .position(|it| matches!(it, Row::Name(_) | Row::Hit(..)))
        };
        let at = at.or(self.side.search.at).or_else(first);
        let Some(row) = at.and_then(|it| rows.get(it)) else {
            return;
        };
        let Some(home) = self.home_of(&self.side.search.workspace.clone()) else {
            return;
        };
        let found = Rc::clone(&self.side.search.found);
        let (path, spot) = match row {
            Row::Name(path) => (path, None),
            Row::Hit(file, hit) => {
                let Some(file) = found.get(*file) else { return };
                (&file.path, file.hits.get(*hit).map(|it| it.spot))
            }
            _ => return,
        };
        self.side.search.at = at;
        self.open_document(
            &home.path(path),
            Opening {
                preview: !stays,
                quiet: !stays,
                spot,
                ..Opening::default()
            },
        );
    }

    fn change_search(&mut self, change: impl FnOnce(&mut Search)) {
        change(&mut self.side.search);
        self.search_files();
    }

    // ---- what it looks like ----

    pub(super) fn file_search_field(&self, _home: &Home) -> Element {
        let (theme, search) = (&self.theme, &self.side.search);
        let hint = self.say("搜索文件和内容", "Search files and contents");
        let mut text = typed(theme, &search.text, hint);
        text.focused = search.in_field;
        let end = units(&search.text);
        if search.text.chars().count() == 1 {
            // Typed in the list of files, where it goes on from.
            text.chosen = Some(end..end);
        }
        text.changed = Some(hears(|desk: &mut Self, text: String| {
            desk.change_search(|it| it.text = text);
        }));
        text.blurred = Some(hears(|desk: &mut Self, ()| {
            desk.side.search.in_field = false;
        }));
        text.key = Some(Rc::new(|key| {
            match key {
                Key::Enter { .. } => super::super::enter(|desk| desk.go_to_result(None, true)),
                Key::Down => super::super::enter(|desk| desk.step_search(1)),
                Key::Up => super::super::enter(|desk| desk.step_search(-1)),
                Key::Escape => super::super::enter(|desk| {
                    if desk.searches_nothing() {
                        return desk.leave_tree();
                    }
                    desk.end_file_search();
                    desk.take_tree_keys();
                }),
                _ => return false,
            }
            true
        }));
        let mut parts = vec![
            icon("magnifyingglass", 13.0, theme.muted_foreground),
            field(text).name("file search"),
        ];
        if search.asked.is_some() {
            parts.push(spinner(12.0));
        }
        if !search.is_empty() {
            type Turn = fn(&mut Search);
            let toggles: [(&str, bool, &'static str, Turn); 3] = [
                (
                    "Aa",
                    search.case,
                    self.say("区分大小写", "Match case"),
                    |it| it.case = !it.case,
                ),
                (
                    "ab|",
                    search.word,
                    self.say("全字匹配", "Whole words"),
                    |it| it.word = !it.word,
                ),
                (
                    ".*",
                    search.regex,
                    self.say("正则表达式", "Regular expression"),
                    |it| it.regex = !it.regex,
                ),
            ];
            for (sign, on_now, hint, turn) in toggles {
                parts.push(self.small_toggle(
                    words(sign, 11.0, theme.muted_foreground).medium(),
                    on_now,
                    hint,
                    move |desk| desk.change_search(turn),
                ));
            }
        }
        parts.push(self.small_toggle(
            icon("line.3.horizontal.decrease", 12.0, theme.muted_foreground),
            search.filters,
            self.say("只在这些文件里找", "Only in some files"),
            |desk| {
                desk.change_search(|it| {
                    it.filters = !it.filters;
                    if !it.filters {
                        it.within.clear();
                        it.without.clear();
                    }
                });
            },
        ));
        let bar = row(parts)
            .gap(3.0)
            .height(30.0)
            .pad(0.0, 5.0, 0.0, 9.0)
            .radius(7.0)
            .background(theme.sidebar_accent);
        let mut all = vec![bar];
        if search.filters {
            type Put = fn(&mut Search, String);
            let fields: [(&str, &'static str, &'static str, Put); 2] = [
                (
                    &search.within,
                    self.say(
                        "只找这些文件，例如 src/, *.ts",
                        "Files to look in, such as src/, *.ts",
                    ),
                    "files to look in",
                    |it, text| it.within = text,
                ),
                (
                    &search.without,
                    self.say(
                        "跳过这些文件，例如 dist/",
                        "Files to leave out, such as dist/",
                    ),
                    "files to leave out",
                    |it, text| it.without = text,
                ),
            ];
            for (value, hint, name, put) in fields {
                let mut pattern = typed(theme, value, hint);
                pattern.size = 12.0;
                pattern.changed = Some(hears(move |desk: &mut Self, text: String| {
                    desk.change_search(|it| put(it, text));
                }));
                all.push(
                    row([field(pattern).name(name)])
                        .height(26.0)
                        .pad_x(9.0)
                        .radius(7.0)
                        .background(theme.sidebar_accent),
                );
            }
        }
        column(all).gap(4.0).pad(4.0, 8.0, 4.0, 8.0)
    }

    /// A small button that stays pressed.
    pub(in crate::desk) fn small_toggle(
        &self,
        sign: Element,
        pressed: bool,
        hint: &'static str,
        act: impl Fn(&mut Self) + 'static,
    ) -> Element {
        let theme = &self.theme;
        row([sign])
            .name(hint)
            .hint(hint)
            .justify(Align::Center)
            .size(22.0, 20.0)
            .radius(5.0)
            .background_if(pressed, theme.accent)
            .border(if pressed {
                theme.ring.alpha(0.5)
            } else {
                theme.ring.alpha(0.0)
            })
            .hover(theme.accent)
            .on_click(on(act))
    }

    pub(super) fn file_search_results(&self, home: &Home) -> Element {
        let search = &self.side.search;
        let rows = Rc::new(search.rows(self.chinese));
        let view = ResultView {
            theme: self.theme.clone(),
            icons: Rc::clone(&self.icons),
            chinese: self.chinese,
            found: Rc::clone(&search.found),
            folded: search.folded.clone(),
            marks: self.marks_of(home),
            at: search.at,
            rows: Rc::clone(&rows),
        };
        let keys = Rc::clone(&rows);
        list(List {
            margin: 4.0,
            place: Some(Rc::clone(&search.place)),
            reveal: search.at.map(|it| (search.steps, it)),
            ..List::new(
                rows.len(),
                RowHeight::Exactly(LINE),
                move |at| match &keys[at] {
                    Row::Title(title, _) => format!("title {title}"),
                    Row::Name(path) => format!("name {path}"),
                    Row::More(_) => "more".into(),
                    Row::File(file) => format!("in {file}"),
                    Row::Hit(file, hit) => format!("hit {file} {hit}"),
                    Row::Said(_) => format!("said {at}"),
                },
                move |at| view.row(at),
            )
        })
        .name("results")
    }
}

struct ResultView {
    theme: Theme,
    icons: Rc<FileIcons>,
    chinese: bool,
    found: Rc<Vec<Found>>,
    folded: HashSet<String>,
    marks: Rc<super::Marks>,
    at: Option<usize>,
    rows: Rc<Vec<Row>>,
}

impl ResultView {
    fn row(&self, at: usize) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let shown = match self.rows.get(at) {
            Some(Row::Title(title, count)) => {
                let title = match count {
                    0 => (*title).to_owned(),
                    count => format!("{title} {count}"),
                };
                return row([words(&title, 11.5, quiet).medium()])
                    .name(title)
                    .height(LINE)
                    .pad(4.0, 12.0, 0.0, 12.0);
            }
            Some(Row::Said(text)) => {
                return row([words(text, 12.5, quiet)]).height(LINE).pad_x(12.0);
            }
            Some(Row::More(count)) => {
                let title = if self.chinese {
                    format!("再显示 {count} 个")
                } else {
                    format!("Show {count} more")
                };
                row([words(&title, 12.5, quiet)])
                    .name(title)
                    .on_click(on(|desk| desk.side.search.all_names = true))
            }
            Some(Row::Name(path)) => {
                let (folder, name) = split(path);
                let color = self
                    .marks
                    .of(path)
                    .map_or(theme.foreground, |it| it.color(theme));
                row([
                    self.icons.file(theme, path, 12.0),
                    words(name, 13.0, color),
                    words(folder, 11.5, quiet).shrink(),
                ])
                .name(format!("found file {path}"))
                .on_click(self.goes(at))
            }
            Some(Row::File(file)) => {
                let Some(file) = self.found.get(*file) else {
                    return space();
                };
                let (folder, name) = split(&file.path);
                let folded = self.folded.contains(&file.path);
                let arrow = if folded {
                    "chevron.right"
                } else {
                    "chevron.down"
                };
                let own = file.path.clone();
                let act = on(move |desk| {
                    let folded = &mut desk.side.search.folded;
                    if !folded.remove(&own) {
                        folded.insert(own.clone());
                    }
                });
                row([
                    row([icon(arrow, 9.0, quiet).semibold()])
                        .width(10.0)
                        .justify(Align::Center),
                    self.icons.file(theme, &file.path, 12.0),
                    words(name, 13.0, theme.foreground),
                    words(folder, 11.5, quiet).grow(),
                    words(file.count.to_string(), 11.0, quiet),
                ])
                .name(format!("found in {}", file.path))
                .on_click(act)
            }
            Some(Row::Hit(file, hit)) => {
                let hit = self.found.get(*file).and_then(|it| it.hits.get(*hit));
                let Some(Hit {
                    line,
                    at: here,
                    spot,
                }) = hit
                else {
                    return space();
                };
                // The match has to be seen, however long its line is.
                let before = &line[..here.start];
                let from = before.char_indices().rev().nth(24).map_or(0, |it| it.0);
                let start = if from > 0 { "…" } else { "" };
                let parts = vec![
                    span(format!("{start}{}", &before[from..])),
                    span(&line[here.clone()])
                        .color(theme.foreground)
                        .background(theme.warning.alpha(0.3)),
                    span(&line[here.end..]),
                ];
                row([row([]).width(10.0), spans(parts, 12.0, quiet).mono().grow()])
                    .name(format!("hit {}", spot.line))
                    .hint(format!("{}: {}", spot.line, line))
                    .on_click(self.goes(at))
            }
            None => return space(),
        };
        let inner = shown
            .gap(6.0)
            .height(LINE)
            .grow()
            .pad_x(9.0)
            .radius(6.0)
            .background_if(self.at == Some(at), theme.accent)
            .hover(theme.accent.alpha(0.5));
        row([inner]).height(LINE).pad_x(4.0)
    }

    fn goes(&self, at: usize) -> Handler<Click> {
        hears(move |desk: &mut Desk, click: Click| desk.go_to_result(Some(at), click.count > 1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_was_found() {
        let hit = |value: Value| {
            let hit = Hit::read(&value).unwrap();
            let found = hit.line[hit.at.clone()].to_owned();
            (hit.spot.column, hit.line, found)
        };
        let plain =
            json!({ "line": 3, "column": 7, "matchLength": 2, "lineContent": "    😀ab cd " });
        assert_eq!(hit(plain), (7, "😀ab cd".into(), "ab".into()));
        let gap = json!({ "line": 1, "column": 2, "matchLength": 3, "lineContent": "    x" });
        assert_eq!(hit(gap), (2, "   x".into(), "   ".into()));
        let cut = json!({
            "line": 1, "column": 900, "matchLength": 1, "lineContent": "yyx", "displayColumn": 3,
        });
        assert_eq!(hit(cut), (900, "yyx".into(), "x".into()));
    }

    #[test]
    fn lists_names_before_contents() {
        let names = ["a.rs", "b/a.rs", "c.md"].map(ToOwned::to_owned).to_vec();
        let mut search = Search {
            text: "a".into(),
            names: Some(Files::new("/w", names)),
            found: Rc::new(vec![Found {
                path: "c.md".into(),
                count: 2,
                hits: Vec::new(),
            }]),
            total: 2,
            ..Search::default()
        };
        let rows = search.rows(false);
        assert_eq!(rows[0], Row::Title("Files", 0));
        assert_eq!(rows[1], Row::Name("a.rs".into()));
        assert_eq!(rows[3..], [Row::Title("Contents", 2), Row::File(0)]);
        // Names are not looked at when only some files count.
        search.within = "b/".into();
        assert_eq!(search.rows(false)[0], Row::Title("Contents", 2));
        search.found = Rc::default();
        assert_eq!(search.rows(false), [Row::Said("Nothing found".into())]);
        search.asked = Some(1);
        assert!(search.rows(false).is_empty());
    }
}
