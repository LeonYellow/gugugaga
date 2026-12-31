//! Everything there is to go to or to do, by a few letters of its name. ⌘K opens it.

mod filter;
mod plus;
mod reach;

use gugugaga_kit::element::*;
use gugugaga_kit::list::{List, RowHeight};
use serde_json::json;
use std::collections::HashMap;
use std::rc::Rc;

pub use self::reach::Reach;
use super::chat::Sayings;
use super::compose::Search;
use super::files::Files;
use super::parts::*;
use super::refs::Refs;
use super::Desk;

const LINE: f64 = 38.0;
const HEADING: f64 = 28.0;
/// The most room its list takes.
const TALLEST: f64 = 460.0;
/// How many lines of a kind are shown before anything is typed, and after, and how many come with each
/// wish to see more.
const FEW: usize = 7;
const MANY: usize = 12;
const MORE: usize = 20;
/// Lines whose keys begin with this do something in the palette itself, which stays open.
const STAYS: &str = "stay ";

/// How many more lines of a kind the user wants to see, by its title.
type Wide = HashMap<&'static str, usize>;

#[derive(Default)]
pub struct Palette {
    query: String,
    /// The line somebody chose, by its key. Until then that is the first that comes into question.
    chosen: Option<String>,
    /// Rises with every choice, to bring it into sight.
    steps: u64,
    wide: Wide,
    about: About,
}

/// What a palette offers.
enum About {
    Everything(Box<Reach>),
    /// The files of a workspace.
    Files(Files),
    /// What the user said in a chat.
    Sayings(Sayings),
    /// Configured quick commands for this workspace.
    Quick,
    /// Markdown starter and workspace templates.
    MdTemplates(Vec<super::editor::MdTemplate>),
    /// What a new workspace can start from.
    Start(Box<Search>),
    /// The branches and tags of a repository.
    Refs(Refs),
    /// Universal `+` search across open tabs, create actions, agents + models, files, history, URLs, web search.
    NewTab {
        group: String,
        files: Files,
    },
}

impl Default for About {
    fn default() -> Self {
        Self::Everything(Box::default())
    }
}

impl Palette {
    pub fn of_files(files: Files) -> Self {
        Self {
            about: About::Files(files),
            ..Self::default()
        }
    }

    pub fn with_query(mut self, query: String) -> Self {
        self.query = query;
        self
    }

    pub fn files_query(&self) -> Option<&str> {
        matches!(self.about, About::Files(_)).then_some(self.query.as_str())
    }

    pub fn of_sayings(sayings: Sayings) -> Self {
        Self {
            about: About::Sayings(sayings),
            ..Self::default()
        }
    }

    pub fn of_md_templates(templates: Vec<super::editor::MdTemplate>) -> Self {
        Self {
            about: About::MdTemplates(templates),
            ..Self::default()
        }
    }

    pub fn take_md_templates(&mut self, templates: Vec<super::editor::MdTemplate>) {
        if matches!(self.about, About::MdTemplates(_)) {
            self.about = About::MdTemplates(templates);
        }
    }

    pub fn of_refs(refs: Refs) -> Self {
        Self {
            about: About::Refs(refs),
            ..Self::default()
        }
    }

    pub fn refs_mut(&mut self) -> Option<&mut Refs> {
        match &mut self.about {
            About::Refs(refs) => Some(refs),
            _ => None,
        }
    }

    pub fn search_mut(&mut self) -> Option<&mut Search> {
        match &mut self.about {
            About::Start(search) => Some(search),
            _ => None,
        }
    }

    pub fn into_search(self) -> Option<Search> {
        match self.about {
            About::Start(search) => Some(*search),
            _ => None,
        }
    }

    fn reach(&self) -> Option<&Reach> {
        match &self.about {
            About::Everything(reach) => Some(reach),
            _ => None,
        }
    }

    fn reach_mut(&mut self) -> Option<&mut Reach> {
        match &mut self.about {
            About::Everything(reach) => Some(reach),
            _ => None,
        }
    }

    pub fn shows_files(&self) -> bool {
        matches!(self.about, About::Files(_))
    }

    /// Whether the tabs the user was in are listed, which then have keys of their own.
    pub fn lists_recent(&self) -> bool {
        self.query.is_empty() && self.reach().is_some_and(|it| !it.is_elsewhere())
    }

    /// The files of the workspace are known now.
    pub fn take_files(&mut self, mut files: Files) {
        files.look_for(&self.query);
        match &mut self.about {
            About::NewTab { files: own, .. } => *own = files,
            _ => self.about = About::Files(files),
        }
    }

    pub fn take_sayings(&mut self, sayings: Sayings) {
        if matches!(self.about, About::Sayings(_)) {
            self.about = About::Sayings(sayings);
        }
    }

    fn ask(&mut self, text: String) {
        match &mut self.about {
            About::Files(files) | About::NewTab { files, .. } => files.look_for(&text),
            _ => {}
        }
        self.begin_again(text);
    }

    /// Another text means another list, which begins at its top.
    fn begin_again(&mut self, text: String) {
        (self.query, self.chosen) = (text, None);
        self.wide.clear();
        self.steps += 1;
    }

    /// Turns to what there is to choose for the filter, and back to what was typed before.
    fn turn_filter_page(&mut self) {
        let query = std::mem::take(&mut self.query);
        let Some(reach) = self.reach_mut() else {
            self.query = query;
            return;
        };
        let text = match reach.choosing.take() {
            Some(before) => before,
            None => {
                reach.choosing = Some(query);
                String::new()
            }
        };
        self.begin_again(text);
    }
}

pub struct Goal {
    pub key: String,
    pub sign: Element,
    pub title: String,
    pub detail: String,
    /// More to find it by.
    pub words: String,
    /// At the end of the line: where it is, or its shortcut.
    pub tail: String,
    pub go: Rc<dyn Fn(&mut Desk)>,
}

struct Section {
    title: &'static str,
    goals: Vec<Goal>,
    /// How many more there are that are not shown.
    rest: usize,
}

/// How well something fits what was typed. Every word has to be in it somewhere.
fn score(typed: &[String], title: &str, words: &str) -> Option<u32> {
    fit(typed, &title.to_lowercase(), &words.to_lowercase())
}

/// The same for what is in small letters already.
pub fn fit(typed: &[String], title: &str, words: &str) -> Option<u32> {
    let mut total = 0;
    for word in typed {
        total += place(title, word)
            .map(|it| it + 40)
            .or_else(|| place(words, word))
            .or_else(|| in_order(title, word))?;
    }
    Some(total)
}

/// Better at the beginning, and better at that of a word than within one.
fn place(text: &str, word: &str) -> Option<u32> {
    let mut best = None;
    for (at, _) in text.match_indices(word) {
        let before = text[..at].chars().next_back();
        let points = match before {
            None if text.len() == word.len() => 60,
            None => 50,
            Some(it) if !it.is_alphanumeric() => 40,
            Some(_) => 20,
        };
        best = best.max(Some(points));
    }
    best
}

/// All letters of a word, in order but not side by side: `nwt` finds `New Terminal`.
fn in_order(text: &str, word: &str) -> Option<u32> {
    let mut letters = text.chars();
    let found = word
        .chars()
        .all(|wanted| letters.any(|letter| letter == wanted));
    (found && word.chars().count() > 1).then_some(5)
}

/// A name in pieces, with those that were typed marked.
fn marked(title: &str, typed: &[String]) -> Vec<(String, bool)> {
    let lower = title.to_lowercase();
    // Some letters are longer in small, and then places do not match.
    if lower.len() != title.len() || typed.is_empty() {
        return vec![(title.to_owned(), false)];
    }
    let mut is_found = vec![false; title.len()];
    for word in typed.iter().filter(|it| !it.is_empty()) {
        for (at, it) in lower.match_indices(word.as_str()) {
            is_found[at..at + it.len()].fill(true);
        }
    }
    let mut pieces: Vec<(String, bool)> = Vec::new();
    for (at, letter) in title.char_indices() {
        match pieces.last_mut().filter(|it| it.1 == is_found[at]) {
            Some(piece) => piece.0.push(letter),
            None => pieces.push((letter.to_string(), is_found[at])),
        }
    }
    pieces
}

impl Section {
    fn new(title: &'static str, goals: Vec<Goal>) -> Self {
        Self {
            title,
            goals,
            rest: 0,
        }
    }

    /// Keeps what fits, best first, and says how well the best one does.
    fn narrow(&mut self, typed: &[String]) -> u32 {
        let goals = std::mem::take(&mut self.goals);
        let mut fitting: Vec<(u32, Goal)> = goals
            .into_iter()
            .filter_map(|it| {
                let more = format!("{} {} {}", it.detail, it.tail, it.words);
                Some((score(typed, &it.title, &more)?, it))
            })
            .collect();
        fitting.sort_by_key(|it| std::cmp::Reverse(it.0));
        let best = fitting.first().map_or(0, |it| it.0);
        self.goals = fitting.into_iter().map(|it| it.1).collect();
        best
    }

    /// Leaves only so many, and more if the user wants to see them.
    fn cut(mut self, most: usize, wide: &Wide) -> Self {
        let most = most + wide.get(self.title).copied().unwrap_or(0);
        // A line that says there is one more takes as much room as that one.
        if self.goals.len() > most + 1 {
            self.rest = self.goals.len() - most;
            self.goals.truncate(most);
        }
        self
    }
}

impl Desk {
    pub fn toggle_palette(&mut self) {
        if self.palette.is_some() {
            self.palette = None;
            return self.uncover();
        }
        self.uncover();
        self.palette = Some(Palette {
            about: About::Everything(Box::new(Reach::new(self.tab_visits.clone()))),
            ..Palette::default()
        });
        self.look_for_agents();
    }

    /// Looks for a start of the workspace that is being written.
    pub(super) fn search_in_palette(&mut self, search: Search) {
        self.palette = Some(Palette {
            about: About::Start(Box::new(search)),
            ..Palette::default()
        });
    }

    /// What is typed while such a start is looked for, and what was found.
    pub(super) fn searched(&mut self) -> Option<(&str, &mut Search)> {
        let palette = self.palette.as_mut()?;
        match &mut palette.about {
            About::Start(search) => Some((&palette.query, search)),
            _ => None,
        }
    }

    pub(super) fn open_palette_quick(&mut self) {
        self.uncover();
        self.palette = Some(Palette {
            about: About::Quick,
            ..Palette::default()
        });
    }

    /// Opens the universal `+` search palette for a tab group.
    pub(super) fn open_new_tab_search(&mut self, group: String) {
        self.uncover();
        self.look_for_agents();
        for kind in self.installed.clone() {
            self.need_models(&kind);
        }
        let mut files = Files::default();
        files.loading = true;
        self.palette = Some(Palette {
            about: About::NewTab { group, files },
            ..Palette::default()
        });
        if let Some(home) = self.here() {
            let root = home.folder.clone();
            let req = home.about(json!({ "rootPath": root }));
            self.client
                .ask("fs:listFiles", vec![req], move |desk, found| {
                    let paths: Vec<String> =
                        serde_json::from_value(found.unwrap_or_default()).unwrap_or_default();
                    if let Some(p) = desk.palette.as_mut() {
                        if matches!(p.about, About::NewTab { .. }) {
                            p.take_files(Files::new(&root, paths));
                        }
                    }
                });
        }
    }

    // ---- which line is chosen ----

    /// The keys of all lines, and which of them is chosen.
    fn chosen_among(&self, sections: &[Section]) -> (Vec<String>, usize) {
        let mut keys = Vec::new();
        for section in sections {
            keys.extend(section.goals.iter().map(|it| it.key.clone()));
            if section.rest > 0 {
                keys.push(format!("{STAYS}more {}", section.title));
            }
        }
        let palette = self.palette.as_ref();
        let chosen = palette.and_then(|it| it.chosen.as_ref());
        let chosen = chosen.and_then(|it| keys.iter().position(|key| key == it));
        // Return goes back to the tab before, as long as nothing else was wanted.
        let is_first = || {
            let recent = palette.is_some_and(Palette::lists_recent);
            let mut keys = keys.iter();
            recent.then(|| keys.position(|it| it.starts_with("recent ")))?
        };
        let at = chosen.or_else(is_first).unwrap_or(0);
        (keys, at)
    }

    fn step_palette(&mut self, by: isize) {
        let (keys, at) = self.chosen_among(&self.sections());
        let Some(palette) = self.palette.as_mut().filter(|_| !keys.is_empty()) else {
            return;
        };
        let next = match by {
            isize::MIN => 0,
            isize::MAX => keys.len() - 1,
            by => (at as isize + by).rem_euclid(keys.len() as isize) as usize,
        };
        (palette.chosen, palette.steps) = (Some(keys[next].clone()), palette.steps + 1);
    }

    /// Does what a line is for, which is the chosen one unless another was clicked. `other` is the second
    /// thing some of them can do.
    fn choose_goal(&mut self, key: Option<String>, other: bool) {
        let sections = self.sections();
        let (mut keys, at) = self.chosen_among(&sections);
        let key = key.or_else(|| (at < keys.len()).then(|| keys.swap_remove(at)));
        let Some(key) = key else { return };
        if let Some(title) = key.strip_prefix("stay more ") {
            return self.see_more(title);
        }
        if let Some((_, act)) = self.other_way(&key).filter(|_| other) {
            self.step_back();
            return act(self);
        }
        let mut goals = sections.into_iter().flat_map(|it| it.goals);
        if let Some(goal) = goals.find(|it| it.key == key) {
            if !key.starts_with(STAYS) {
                self.step_back();
            }
            (goal.go)(self);
        }
    }

    /// Shows more of a kind, and chooses the first that was not there before.
    fn see_more(&mut self, title: &str) {
        let sections = self.sections();
        let Some(section) = sections.iter().find(|it| it.title == title) else {
            return;
        };
        let (title, shown) = (section.title, section.goals.len());
        if let Some(palette) = self.palette.as_mut() {
            *palette.wide.entry(title).or_default() += MORE;
        }
        let sections = self.sections();
        let section = sections.iter().find(|it| it.title == title);
        let next = section.and_then(|it| it.goals.get(shown));
        let next = next.map(|it| it.key.clone());
        if let Some(palette) = self.palette.as_mut() {
            (palette.chosen, palette.steps) = (next, palette.steps + 1);
        }
    }

    // ---- what there is ----

    fn sections(&self) -> Vec<Section> {
        let Some(palette) = &self.palette else {
            return Vec::new();
        };
        let query = palette.query.trim().to_owned();
        let typed: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(Into::into)
            .collect();
        let section = |title, goals| vec![Section::new(title, goals)];
        let mut sections = match &palette.about {
            About::Everything(reach) => self.sections_of_all(palette, reach, &query, &typed),
            About::Files(files) => {
                if let Some((title, goals)) = self.special_file_goals(&query) {
                    section(title, goals)
                } else {
                    let title = if typed.is_empty() {
                        self.say("最近打开的文件", "Recent files")
                    } else {
                        self.say("文件", "Files")
                    };
                    section(title, self.file_goals(files, !typed.is_empty()))
                }
            }
            About::Sayings(sayings) => {
                // They stay in the order in which they were said.
                let mut goals = self.saying_goals(sayings);
                goals.retain(|it| score(&typed, &it.title, &it.words).is_some());
                section(self.say("你说过的话", "What you said"), goals)
            }
            About::Quick => {
                let mut goals = self.quick_goals();
                if !typed.is_empty() {
                    goals.retain(|it| score(&typed, &it.title, &it.words).is_some());
                }
                section(self.say("快捷命令", "Quick commands"), goals)
            }
            About::MdTemplates(items) => {
                let mut goals = self.md_template_goals(items);
                if !typed.is_empty() {
                    goals.retain(|it| score(&typed, &it.title, &it.detail).is_some());
                }
                section(self.say("新建 Markdown", "New Markdown"), goals)
            }
            About::Refs(refs) => section("", self.ref_goals(refs, &typed)),
            // These come from elsewhere, where they were looked for already.
            About::Start(search) => section("", self.start_goals(search, &query)),
            About::NewTab { group, files } => self.new_tab_sections(group, files, &query, &typed),
        };
        sections.retain(|it| !it.goals.is_empty());
        sections
    }

    // ---- what it looks like ----

    fn palette_hint(&self, about: &About) -> &'static str {
        match about {
            About::Files(_) => {
                let q = self.palette.as_ref().map_or("", |p| p.query.trim());
                if q.starts_with(':') {
                    self.say("输入行号跳转…", "Type a line number…")
                } else if q.starts_with('@') {
                    self.say("转到文件中的符号…", "Go to symbol in file…")
                } else if q.starts_with('#') {
                    self.say("转到工作区符号…", "Go to symbol in workspace…")
                } else {
                    self.say(
                        "输入文件名、/绝对路径、:行号、@符号 或 #工作区符号",
                        "Type a file name, /path, :line, @symbol, or #workspace symbol",
                    )
                }
            }
            About::Sayings(_) => self.say(
                "跳到你在这个聊天里说过的话",
                "Go to something you said in this chat",
            ),
            About::Quick => self.say("运行一条快捷命令", "Run a quick command"),
            About::MdTemplates(_) => self.say("搜索 Markdown 模板…", "Search Markdown templates…"),
            About::Start(search) => search.hint(self.chinese),
            About::Refs(refs) => refs.hint,
            About::NewTab { .. } => self.say(
                "搜索打开的标签页、历史记录、文件、URL 和智能体…",
                "Search open tabs, history, files, URLs, agents…",
            ),
            About::Everything(reach) if reach.choosing.is_some() => {
                self.say("只看哪些项目", "Only in which projects")
            }
            About::Everything(_) => self.say(
                "跳转到标签、工作区、设置，或输入命令",
                "Go to a tab, a workspace or a setting, or type a command",
            ),
        }
    }

    /// The field, with what is looked in before it.
    fn palette_head(&self, palette: &Palette) -> Element {
        let theme = &self.theme;
        let mut query = typed(theme, &palette.query, self.palette_hint(&palette.about));
        query.size = 15.0;
        query.focused = true;
        if matches!(palette.about, About::Files(_)) && !palette.query.is_empty() {
            let end = palette.query.encode_utf16().count();
            query.chosen = Some(end..end);
        }
        query.changed = Some(hears(|desk, text| {
            if let Some(palette) = desk.palette.as_mut() {
                palette.ask(text);
            }
            desk.starts_typed();
            desk.search_workspace_symbols_if_needed();
        }));
        let reach = palette.reach();
        let finds_all = reach.is_some();
        let choosing = reach.is_some_and(|it| it.choosing.is_some());
        query.key = Some(Rc::new(move |key| {
            match key {
                Key::Tab if finds_all => super::enter(Desk::toggle_filter_page),
                Key::Up | Key::BackTab => super::enter(|desk| desk.step_palette(-1)),
                Key::Down | Key::Tab => super::enter(|desk| desk.step_palette(1)),
                Key::First => super::enter(|desk| desk.step_palette(isize::MIN)),
                Key::Last => super::enter(|desk| desk.step_palette(isize::MAX)),
                Key::Enter { command, .. } => {
                    super::enter(move |desk| desk.choose_goal(None, command));
                }
                Key::Escape if choosing => super::enter(Desk::toggle_filter_page),
                Key::Escape => super::enter(Desk::step_back),
                Key::BackspaceAtStart | Key::ShiftDelete => return false,
            }
            true
        }));
        let mut parts = vec![icon("magnifyingglass", 16.0, theme.muted_foreground)];
        parts.push(field(query).name("palette"));
        if finds_all && self.can_filter() {
            let is_on = choosing || reach.is_some_and(|it| it.filter.is_on());
            let color = if is_on {
                theme.info
            } else {
                theme.muted_foreground
            };
            let hint = self.say("只看某些项目或主机 ⇥", "Only some projects or hosts ⇥");
            parts.push(
                row([icon("line.3.horizontal.decrease", 14.0, color)])
                    .name("filter the palette")
                    .hint(hint)
                    .justify(Align::Center)
                    .size(26.0, 26.0)
                    .radius(6.0)
                    .hover(theme.accent)
                    .on_click(on(Self::toggle_filter_page)),
            );
        }
        row(parts).gap(9.0).height(48.0).pad(0.0, 12.0, 0.0, 16.0)
    }

    pub(super) fn palette_layer(&self) -> Option<Element> {
        let (theme, palette) = (&self.theme, self.palette.as_ref()?);
        let sections = self.sections();
        let (keys, chosen) = self.chosen_among(&sections);
        let typed: Vec<String> = match &palette.about {
            // What fits there was found by other rules.
            About::Files(_) | About::Start(_) => Vec::new(),
            _ => palette
                .query
                .to_lowercase()
                .split_whitespace()
                .map(Into::into)
                .collect(),
        };
        let other = keys.get(chosen).and_then(|it| self.other_way(it));

        let mut lines: Vec<(String, f64, Element)> = Vec::new();
        let (mut at, mut chosen_line) = (0, 0);
        for section in sections {
            if !section.title.is_empty() {
                let heading = row([words(section.title, 11.5, theme.muted_foreground).medium()])
                    .pad(6.0, 16.0, 0.0, 16.0);
                lines.push((format!("heading {}", section.title), HEADING, heading));
            }
            for goal in section.goals {
                if at == chosen {
                    // The heading of the first one belongs to it.
                    chosen_line = if at == 0 { 0 } else { lines.len() };
                }
                let key = goal.key.clone();
                let line = self.goal_line(goal, at == chosen, &typed);
                lines.push((key, LINE, line));
                at += 1;
            }
            if section.rest > 0 {
                if at == chosen {
                    chosen_line = lines.len();
                }
                let key = format!("{STAYS}more {}", section.title);
                let line = self.goal_line(self.more_goal(&key, section.rest), at == chosen, &[]);
                lines.push((key, LINE, line));
                at += 1;
            }
        }
        let tall: f64 = lines.iter().map(|it| it.1).sum::<f64>() + 12.0;
        let drawn: Vec<Element> = lines.iter().map(|it| it.2.clone()).collect();
        let heights: Vec<f64> = lines.iter().map(|it| it.1).collect();
        let names: Vec<String> = lines.into_iter().map(|it| it.0).collect();
        let results = if keys.is_empty() {
            let said = self.excuse(palette);
            row([words(said, 13.0, theme.muted_foreground)])
                .height(64.0)
                .justify(Align::Center)
        } else {
            column([list(List {
                margin: 6.0,
                reveal: Some((palette.steps, chosen_line)),
                ..List::new(
                    names.len(),
                    RowHeight::Each(Rc::new(move |at| heights[at])),
                    move |at| names[at].clone(),
                    move |at| drawn[at].clone(),
                )
            })])
            .height(tall.min(TALLEST).min((self.size.height - 220.0).max(120.0)))
        };
        let mut parts = vec![self.palette_head(palette)];
        if let Some(reach) = palette.reach().filter(|it| it.filter.is_on()) {
            parts.push(self.filter_chips(&reach.filter));
        }
        parts.extend([
            line(theme.border),
            results.name("results"),
            line(theme.border),
            self.palette_foot(palette, other.map(|it| it.0)),
        ]);
        let panel = column(parts).width((self.size.width - 80.0).clamp(320.0, 720.0));
        let layer = floating_at(theme, "command palette", panel, 64.0);
        Some(layer.on_click(on(Self::step_back)))
    }

    /// Why nothing is listed.
    fn excuse(&self, palette: &Palette) -> String {
        let blank = palette.query.trim().is_empty();
        let nothing = self.say("没有找到", "Nothing found");
        match &palette.about {
            About::Files(files) if files.loading => {
                self.say("正在列出文件…", "Listing the files…").into()
            }
            About::Files(files) if blank && !files.is_empty() => {
                self.say("输入几个字母开始找", "Type to search").into()
            }
            About::Sayings(sayings) if sayings.loading => self
                .say("正在读取对话…", "Reading the conversation…")
                .into(),
            About::Sayings(_) if blank => self
                .say("你还没有说过话", "You have not said anything yet")
                .into(),
            About::Start(search) => search.excuse(self.chinese),
            About::Refs(refs) if refs.loading => {
                self.say("正在列出分支…", "Listing the branches…").into()
            }
            About::Everything(reach) if reach.filter.is_on() && reach.choosing.is_none() => self
                .say(
                    "选中的项目里没有找到",
                    "Nothing found in the chosen projects",
                )
                .into(),
            _ => nothing.to_owned(),
        }
    }

    /// What goes on, and what the keys do.
    fn palette_foot(&self, palette: &Palette, other: Option<&str>) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let mut parts = Vec::new();
        parts.push(space());
        let reach = palette.reach();
        let keys = match &palette.about {
            About::Start(_) | About::Refs(_) => self.say(
                "↑↓ 选择　↩ 就用它　esc 返回",
                "↑↓ choose   ↩ use   esc back",
            ),
            About::Everything(it) if it.choosing.is_some() => self.say(
                "↑↓ 选择　↩ 勾选　esc 看结果",
                "↑↓ choose   ↩ check   esc results",
            ),
            _ => self.say(
                "↑↓ 选择　↩ 打开　esc 关闭",
                "↑↓ choose   ↩ open   esc close",
            ),
        };
        let mut said = Vec::new();
        let mod_enter = super::keys::shortcut("Mod+Enter");
        said.extend(other.map(|it| format!("{mod_enter} {it}")));
        if reach.is_some_and(|it| !it.is_elsewhere()) && self.can_filter() {
            said.push(self.say("⇥ 筛选", "⇥ filter").into());
        }
        said.push(keys.into());
        let between = if self.chinese { "　" } else { "   " };
        parts.push(words(said.join(between), 11.0, quiet).name("palette keys"));
        row(parts).gap(7.0).height(30.0).pad_x(16.0)
    }

    fn more_goal(&self, key: &str, rest: usize) -> Goal {
        Goal {
            key: key.to_owned(),
            sign: icon("ellipsis", 14.0, self.theme.muted_foreground),
            title: if self.chinese {
                format!("还有 {rest} 个…")
            } else {
                format!("{rest} more…")
            },
            detail: String::new(),
            words: String::new(),
            tail: String::new(),
            go: Rc::new(|_| {}),
        }
    }

    fn goal_line(&self, goal: Goal, chosen: bool, typed: &[String]) -> Element {
        let theme = &self.theme;
        let mut text: Vec<Span> = marked(&goal.title, typed)
            .into_iter()
            .map(|(piece, is_found)| {
                let piece = span(piece).color(theme.foreground);
                if is_found {
                    piece.thickness(Thickness::Bold)
                } else {
                    piece
                }
            })
            .collect();
        if !goal.detail.is_empty() {
            text.push(span(format!("   {}", goal.detail)).color(theme.muted_foreground));
        }
        let color = if chosen {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        let key = goal.key;
        row([row([
            row([goal.sign]).width(16.0).justify(Align::Center),
            spans(text, 13.0, theme.foreground).grow(),
            words(goal.tail, 12.0, color).max_width(220.0),
        ])
        .name(if chosen {
            format!("chosen {}", goal.title)
        } else {
            format!("goal {}", goal.title)
        })
        .grow()
        .gap(10.0)
        .height(LINE - 2.0)
        .pad_x(10.0)
        .radius(7.0)
        .background_if(
            chosen,
            theme.accent.alpha(if theme.dark { 0.7 } else { 1.0 }),
        )
        .hover(if chosen {
            theme.accent
        } else {
            theme.accent.alpha(0.4)
        })
        .on_click(on(move |desk| {
            let held = gugugaga_kit::views::held().command;
            desk.choose_goal(Some(key.clone()), held);
        }))])
        .pad(1.0, 6.0, 1.0, 6.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn points(typed: &str, title: &str, words: &str) -> Option<u32> {
        let typed: Vec<String> = typed.split_whitespace().map(Into::into).collect();
        score(&typed, title, words)
    }

    #[test]
    fn finds_by_words_and_letters() {
        assert!(points("登录", "修登录页", "").is_some());
        assert!(points("fix demo", "fix-login", "demo").is_some());
        assert!(points("fix other", "fix-login", "demo").is_none());
        assert!(points("nwt", "New Terminal", "").is_some());
        assert!(points("n", "Terminal", "").is_some() && points("x", "Terminal", "").is_none());
    }

    #[test]
    fn puts_better_matches_first() {
        let mut titles = ["determined", "new terminal", "terminal", "term"];
        titles.sort_by_key(|it| std::cmp::Reverse(points("term", it, "").unwrap()));
        assert_eq!(titles, ["term", "terminal", "new terminal", "determined"]);
        // What it is called counts for more than what else is known of it.
        assert!(points("demo", "a demo", "") > points("demo", "main", "demo"));
    }

    #[test]
    fn marks_what_was_typed() {
        let of = |title: &str, typed: &str| {
            let typed: Vec<String> = typed.split_whitespace().map(Into::into).collect();
            let pieces = marked(title, &typed).into_iter();
            let pieces = pieces.map(|(it, on)| if on { format!("[{it}]") } else { it });
            pieces.collect::<String>()
        };
        assert_eq!(of("Fix Login page", "login fi"), "[Fi]x [Login] page");
        assert_eq!(of("修登录页", "登录"), "修[登录]页");
        assert_eq!(of("aaa", "aa"), "[aa]a");
        assert_eq!(of("İx", "x"), "İx");
        assert_eq!(of("abc", ""), "abc");
    }

    #[test]
    fn says_how_many_more_there_are() {
        let goal = |at: usize| Goal {
            key: at.to_string(),
            sign: space(),
            title: String::new(),
            detail: String::new(),
            words: String::new(),
            tail: String::new(),
            go: Rc::new(|_| {}),
        };
        let of = |count: usize, wide: usize| {
            let section = Section::new("x", (0..count).map(goal).collect());
            let section = section.cut(6, &[("x", wide)].into());
            (section.goals.len(), section.rest)
        };
        assert_eq!((of(6, 0), of(7, 0), of(8, 0)), ((6, 0), (7, 0), (6, 2)));
        assert_eq!((of(30, 20), of(20, 20)), ((26, 4), (20, 0)));
    }
}
