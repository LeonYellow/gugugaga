//! Grammars for TextMate, which say what each part of a text is. Lines are read one after the other as
//! VS Code does it: rules begin and end, and what is open at the end of a line is still open in the next.

mod letters;
mod pattern;
mod scopes;
mod syntax;

use serde_json::Value;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

pub use self::letters::is_word;
use self::pattern::{Machine, Pattern, Search, Tired};
pub use self::scopes::Scope;

/// Longer lines are left alone, and what follows is read as if they were not there.
const LONGEST: usize = 4000;
/// A line that takes more steps ends the reading. This is some 20 ms.
const STEPS: u32 = 2_000_000;
/// So many rules can be open within each other, and what groups took be read this deep.
const DEEPEST: usize = 400;
const INNER: usize = 12;
/// So many ends that repeat what began them are kept.
const ENDS: usize = 200;
/// No rule: the end of the one that is open.
const END: u32 = u32::MAX;

/// A pattern, made into a program once somebody looks for it.
struct Source {
    text: Box<str>,
    made: OnceLock<Option<Pattern>>,
}

impl Source {
    fn new(text: impl Into<Box<str>>) -> Self {
        Self {
            text: text.into(),
            made: OnceLock::new(),
        }
    }

    /// None for one that makes no sense, which then never fits.
    fn pattern(&self) -> Option<&Pattern> {
        self.made
            .get_or_init(|| Pattern::new(&self.text).ok())
            .as_ref()
    }
}

/// What something is called, which can depend on what was found.
#[derive(Default)]
struct Name {
    text: Option<Box<str>>,
    varies: bool,
}

struct Capture {
    name: Name,
    content: Name,
    /// What it took is read by a rule of its own.
    inner: Option<u32>,
}

type Captures = Box<[Option<Capture>]>;

/// The end of a rule. It can repeat what its beginning took.
struct End {
    source: u32,
    repeats: bool,
}

enum Rule {
    Match {
        name: Name,
        source: u32,
        captures: Captures,
    },
    /// Only stands for others.
    Group { name: Name, inside: Box<[u32]> },
    Span {
        name: Name,
        content: Name,
        begin: u32,
        begun: Captures,
        end: End,
        ended: Captures,
        end_last: bool,
        inside: Box<[u32]>,
    },
    /// Goes on as long as each line begins with something.
    While {
        name: Name,
        content: Name,
        begin: u32,
        begun: Captures,
        goes_on: End,
        went_on: Captures,
        inside: Box<[u32]>,
    },
}

impl Rule {
    fn name(&self) -> &Name {
        match self {
            Self::Match { name, .. }
            | Self::Group { name, .. }
            | Self::Span { name, .. }
            | Self::While { name, .. } => name,
        }
    }
}

/// What is looked for while a rule is open: patterns, and the rules they belong to.
type Wanted = Box<[(u32, u32)]>;

pub struct Grammar {
    rules: Vec<Rule>,
    sources: Vec<Source>,
    wanted: Vec<OnceLock<Wanted>>,
    ends: Mutex<HashMap<String, Arc<Source>>>,
    root: Scope,
}

/// The rules that are open at the end of a line.
#[derive(Clone)]
pub struct State(Arc<Frame>);

struct Frame {
    under: Option<Arc<Frame>>,
    rule: u32,
    end: Option<Arc<Source>>,
    name: Scope,
    content: Scope,
    /// Its beginning took all that was left of its line.
    took_line: bool,
}

impl PartialEq for State {
    fn eq(&self, other: &Self) -> bool {
        let (mut a, mut b) = (&self.0, &other.0);
        loop {
            if Arc::ptr_eq(a, b) {
                return true;
            }
            let ends = (a.end.as_ref(), b.end.as_ref());
            let same_end = match ends {
                (Some(a), Some(b)) => a.text == b.text,
                (None, None) => true,
                _ => false,
            };
            let is_same = same_end
                && (a.rule, a.name, a.content, a.took_line)
                    == (b.rule, b.name, b.content, b.took_line);
            match (is_same, &a.under, &b.under) {
                (true, Some(next), Some(other)) => (a, b) = (next, other),
                (true, None, None) => return true,
                _ => return false,
            }
        }
    }
}

impl Eq for State {}

impl std::fmt::Debug for State {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "State({:?})", self.0.content)
    }
}

// ---- making a grammar ----

/// Names in a grammar, and what they stand for right here. Inner ones come first.
struct Shelf<'a> {
    own: Vec<&'a Value>,
    grammar: usize,
}

struct Maker<'a> {
    grammars: &'a [Value],
    /// Each description becomes one rule, however often it is named. By its address.
    known: HashMap<*const Value, u32>,
    drafts: Vec<Draft<'a>>,
    sources: HashMap<&'a str, u32>,
    texts: Vec<&'a str>,
    todo: Vec<(u32, &'a Value, Arc<Shelf<'a>>)>,
}

type CaptureEntry<'a> = (&'a Value, Option<u32>);

/// A rule whose parts may not be known yet.
struct Draft<'a> {
    about: Option<&'a Value>,
    /// The rules in it; none for those that are nowhere to be found.
    inside: Vec<Option<u32>>,
    captures: [Vec<Option<CaptureEntry<'a>>>; 2],
}

fn text_of<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    value[name].as_str().filter(|it| !it.is_empty())
}

impl<'a> Maker<'a> {
    fn source(&mut self, text: &'a str) -> u32 {
        *self.sources.entry(text).or_insert_with(|| {
            self.texts.push(text);
            self.texts.len() as u32 - 1
        })
    }

    fn end(&mut self, text: &'a str) -> End {
        let bytes = text.as_bytes().windows(2);
        End {
            source: self.source(text),
            repeats: bytes
                .into_iter()
                .any(|it| it[0] == b'\\' && it[1].is_ascii_digit()),
        }
    }

    fn rule(&mut self, about: &'a Value, shelf: &Arc<Shelf<'a>>) -> u32 {
        if let Some(known) = self.known.get(&std::ptr::from_ref(about)) {
            return *known;
        }
        let id = self.drafts.len() as u32;
        self.drafts.push(Draft {
            about: Some(about),
            inside: Vec::new(),
            captures: Default::default(),
        });
        self.known.insert(about, id);
        self.todo.push((id, about, Arc::clone(shelf)));
        id
    }

    /// The rule a grammar itself stands for.
    fn whole(&mut self, grammar: usize) -> u32 {
        let shelf = Arc::new(Shelf {
            own: vec![&self.grammars[grammar]["repository"]],
            grammar,
        });
        self.rule(&self.grammars[grammar], &shelf)
    }

    fn named(&mut self, name: &str, shelf: &Arc<Shelf<'a>>) -> Option<u32> {
        if name == "$self" {
            return Some(self.whole(shelf.grammar));
        }
        if name == "$base" {
            return Some(self.whole(0));
        }
        if let Some(name) = name.strip_prefix('#') {
            let found = shelf.own.iter().rev().find_map(|it| it.get(name))?;
            return Some(self.rule(found, shelf));
        }
        let (scope, name) = match name.split_once('#') {
            Some((scope, name)) => (scope, Some(name)),
            None => (name, None),
        };
        let grammar = self
            .grammars
            .iter()
            .position(|it| it["scopeName"] == scope)?;
        let Some(name) = name else {
            return Some(self.whole(grammar));
        };
        let own = &self.grammars[grammar]["repository"];
        let shelf = Arc::new(Shelf {
            own: vec![own],
            grammar,
        });
        Some(self.rule(own.get(name)?, &shelf))
    }

    fn inside(&mut self, about: &'a Value, shelf: &Arc<Shelf<'a>>) -> Vec<Option<u32>> {
        let all = about["patterns"].as_array().into_iter().flatten();
        let one = |it: &'a Value| match text_of(it, "include") {
            Some(name) => self.named(name, shelf),
            None => Some(self.rule(it, shelf)),
        };
        all.map(one).collect()
    }

    fn captures(
        &mut self,
        about: &'a Value,
        names: [&str; 2],
        shelf: &Arc<Shelf<'a>>,
    ) -> Vec<Option<(&'a Value, Option<u32>)>> {
        let mut all = Vec::new();
        let found = names.iter().find_map(|it| about[*it].as_object());
        for (number, capture) in found.into_iter().flatten() {
            let Some(at) = number.parse::<usize>().ok().filter(|it| *it < 1000) else {
                continue;
            };
            if all.len() <= at {
                all.resize_with(at + 1, || None);
            }
            let inner = capture["patterns"].is_array();
            let inner = inner.then(|| self.rule(capture, shelf));
            all[at] = Some((capture, inner));
        }
        all
    }

    fn work(&mut self) {
        while let Some((id, about, shelf)) = self.todo.pop() {
            let id = id as usize;
            if text_of(about, "match").is_some() {
                self.drafts[id].captures[0] = self.captures(about, ["captures", ""], &shelf);
                continue;
            }
            if !about["begin"].is_string() {
                // Only here a rule can bring names of its own.
                let own = &about["repository"];
                let is_root = std::ptr::eq(about, &self.grammars[shelf.grammar]);
                let shelf = if own.is_object() && !is_root {
                    Arc::new(Shelf {
                        own: shelf.own.iter().copied().chain([own]).collect(),
                        grammar: shelf.grammar,
                    })
                } else {
                    shelf
                };
                self.drafts[id].inside = match text_of(about, "include") {
                    Some(name) if !about["patterns"].is_array() => vec![self.named(name, &shelf)],
                    _ => self.inside(about, &shelf),
                };
                continue;
            }
            let last = if text_of(about, "while").is_some() {
                "whileCaptures"
            } else {
                "endCaptures"
            };
            self.drafts[id].captures = [
                self.captures(about, ["beginCaptures", "captures"], &shelf),
                self.captures(about, [last, "captures"], &shelf),
            ];
            self.drafts[id].inside = self.inside(about, &shelf);
        }
    }

    /// Rules in which nothing could be found are left out, and so are those that only hold such.
    fn leave_out(&mut self) {
        let can_be_empty: Vec<bool> = self
            .drafts
            .iter()
            .map(|it| it.about.is_some_and(|it| text_of(it, "match").is_none()))
            .collect();
        let mut empty = vec![false; self.drafts.len()];
        loop {
            let mut changed = false;
            for (at, draft) in self.drafts.iter().enumerate() {
                let is_gone = |it: &Option<u32>| it.is_none_or(|it| empty[it as usize]);
                let is_empty = can_be_empty[at]
                    && !draft.inside.is_empty()
                    && draft.inside.iter().all(is_gone);
                if is_empty && !empty[at] {
                    empty[at] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        for draft in &mut self.drafts {
            draft
                .inside
                .retain(|it| it.is_some_and(|it| !empty[it as usize]));
        }
    }
}

fn name(value: &Value, key: &str) -> Name {
    let text = text_of(value, key);
    Name {
        text: text.map(Into::into),
        varies: text.is_some_and(|it| {
            let after = it.split('$').skip(1);
            let mut after = after.map(|it| it.trim_start_matches('{'));
            after.any(|it| it.starts_with(|it: char| it.is_ascii_digit()))
        }),
    }
}

/// `\z` means the end of a line here, and not what comes after its break.
fn without_text_end(text: &str) -> String {
    let mut all = String::with_capacity(text.len());
    let mut letters = text.chars();
    while let Some(letter) = letters.next() {
        if letter != '\\' {
            all.push(letter);
            continue;
        }
        match letters.next() {
            Some('z') => all += "$(?!\\n)(?<!\\n)",
            Some(next) => all.extend(['\\', next]),
            None => all.push('\\'),
        }
    }
    all
}

impl Grammar {
    /// Makes a grammar out of its own description, which comes first, and those of others it names.
    pub fn new(grammars: &[Value]) -> Option<Self> {
        let scope = text_of(grammars.first()?, "scopeName")?;
        let mut maker = Maker {
            grammars,
            known: HashMap::new(),
            drafts: Vec::new(),
            sources: HashMap::new(),
            texts: Vec::new(),
            todo: Vec::new(),
        };
        maker.whole(0);
        maker.work();
        maker.leave_out();
        let drafts = std::mem::take(&mut maker.drafts);
        let captures = |all: Vec<Option<(&Value, Option<u32>)>>| -> Captures {
            let one = |it: Option<(&Value, Option<u32>)>| {
                let (about, inner) = it?;
                Some(Capture {
                    name: name(about, "name"),
                    content: name(about, "contentName"),
                    inner,
                })
            };
            all.into_iter().map(one).collect()
        };
        let mut rules = Vec::with_capacity(drafts.len());
        for draft in drafts {
            let about = draft.about?;
            let is_whole = grammars.iter().any(|it| std::ptr::eq(it, about));
            // A grammar is called by its scope, and not by its title.
            let own = name(about, if is_whole { "scopeName" } else { "name" });
            let inside: Box<[u32]> = draft.inside.into_iter().flatten().collect();
            let [first, second] = draft.captures;
            if let Some(text) = text_of(about, "match").filter(|_| !is_whole) {
                rules.push(Rule::Match {
                    name: own,
                    source: maker.source(text),
                    captures: captures(first),
                });
                continue;
            }
            let Some(begin) = about["begin"].as_str().filter(|_| !is_whole) else {
                rules.push(Rule::Group { name: own, inside });
                continue;
            };
            let begin = maker.source(begin);
            let (begun, second) = (captures(first), captures(second));
            let content = name(about, "contentName");
            if let Some(text) = text_of(about, "while") {
                let goes_on = maker.end(text);
                rules.push(Rule::While {
                    name: own,
                    content,
                    begin,
                    begun,
                    goes_on,
                    went_on: second,
                    inside,
                });
                continue;
            }
            // Without an end it stays open.
            let end = maker.end(text_of(about, "end").unwrap_or("(?!)"));
            let last = &about["applyEndPatternLast"];
            rules.push(Rule::Span {
                name: own,
                content,
                begin,
                begun,
                end,
                ended: second,
                end_last: *last == true || last.as_u64().is_some_and(|it| it > 0),
                inside,
            });
        }
        let sources = maker.texts.iter();
        let sources: Vec<Source> = sources
            .map(|it| Source::new(without_text_end(it)))
            .collect();
        let wanted = rules.iter().map(|_| OnceLock::new()).collect();
        Some(Self {
            rules,
            sources,
            wanted,
            ends: Mutex::default(),
            root: Scope::default().with(scope),
        })
    }

    /// Its patterns that make no sense, which never fit.
    pub fn nonsense(&self) -> Vec<&str> {
        let bad = self.sources.iter().filter(|it| it.pattern().is_none());
        bad.map(|it| &*it.text).collect()
    }

    /// Everything that can begin while a rule is open, in the order it is tried.
    fn wanted(&self, rule: u32) -> &[(u32, u32)] {
        self.wanted[rule as usize].get_or_init(|| {
            let mut all = Vec::new();
            let mut seen = vec![false; self.rules.len()];
            let own = &self.rules[rule as usize];
            match own {
                Rule::Match { source, .. } => all.push((*source, rule)),
                Rule::Group { .. } => self.collect(rule, &mut seen, &mut all),
                Rule::Span {
                    inside,
                    end,
                    end_last,
                    ..
                } => {
                    if !end_last {
                        all.push((end.source, END));
                    }
                    inside
                        .iter()
                        .for_each(|it| self.collect(*it, &mut seen, &mut all));
                    if *end_last {
                        all.push((end.source, END));
                    }
                }
                Rule::While { inside, .. } => {
                    inside
                        .iter()
                        .for_each(|it| self.collect(*it, &mut seen, &mut all));
                }
            }
            all.into()
        })
    }

    /// What comes a second time could not be found before the first.
    fn collect(&self, rule: u32, seen: &mut [bool], all: &mut Vec<(u32, u32)>) {
        let mut todo = vec![rule];
        while let Some(rule) = todo.pop() {
            if std::mem::replace(&mut seen[rule as usize], true) {
                continue;
            }
            match &self.rules[rule as usize] {
                Rule::Match { source, .. } => all.push((*source, rule)),
                Rule::Span { begin, .. } | Rule::While { begin, .. } => all.push((*begin, rule)),
                Rule::Group { inside, .. } => todo.extend(inside.iter().rev()),
            }
        }
    }

    /// An end that repeats what its beginning took.
    fn resolved(&self, source: u32, text: &str, taken: &[Option<Range<usize>>]) -> Arc<Source> {
        let own = &self.sources[source as usize].text;
        let mut whole = String::with_capacity(own.len());
        let mut letters = own.chars().peekable();
        while let Some(letter) = letters.next() {
            if letter != '\\' {
                whole.push(letter);
                continue;
            }
            let mut number = String::new();
            while let Some(digit) = letters.next_if(char::is_ascii_digit) {
                number.push(digit);
            }
            if number.is_empty() {
                whole.push('\\');
                whole.extend(letters.next());
                continue;
            }
            let group = number
                .parse::<usize>()
                .ok()
                .and_then(|it| taken.get(it)?.clone());
            for letter in group.map_or("", |it| &text[it]).chars() {
                if "-\\{}*+?|^$.,[]()#".contains(letter) || letter.is_whitespace() {
                    whole.push('\\');
                }
                whole.push(letter);
            }
        }
        let mut ends = self.ends.lock().unwrap_or_else(PoisonError::into_inner);
        if ends.len() >= ENDS {
            ends.clear();
        }
        let end = ends
            .entry(whole)
            .or_insert_with_key(|it| Arc::new(Source::new(it.as_str())));
        Arc::clone(end)
    }

    /// Reads a line without its end. Hears what its parts are, in order, and gives back what is open
    /// after it. None when it took too long.
    pub fn line(
        &self,
        line: &str,
        before: Option<&State>,
        mut hear: impl FnMut(Scope, Range<usize>),
    ) -> Option<State> {
        let first_line = before.is_none();
        let before = before.cloned().unwrap_or_else(|| {
            State(Arc::new(Frame {
                under: None,
                rule: 0,
                end: None,
                name: self.root,
                content: self.root,
                took_line: false,
            }))
        });
        if line.len() > LONGEST {
            return Some(before);
        }
        thread_local! {
            static WORK: RefCell<Work> = RefCell::default();
        }
        WORK.with_borrow_mut(|work| {
            work.machine.steps = STEPS;
            work.parts.clear();
            let mut text = std::mem::take(&mut work.text);
            text.clear();
            text.push_str(line);
            text.push('\n');
            let mut reading = Reading {
                grammar: self,
                work,
                last: 0,
            };
            let stack = Stack::of(&before.0);
            let after = reading.read(&text, first_line, 0, stack, true, 0);
            for (scope, range) in reading.work.parts.drain(..) {
                let range = range.start..range.end.min(line.len());
                if !range.is_empty() {
                    hear(scope, range);
                }
            }
            work.text = text;
            Some(State(after.ok()?.top().frame.clone()))
        })
    }
}

// ---- reading a line ----

/// What is known of a pattern in the line that is read.
#[derive(Clone, Copy, Default)]
struct Known {
    round: u32,
    /// It does not begin anywhere before this.
    until: u32,
    /// Where it begins, or a place that is not there.
    at: u32,
}

#[derive(Default)]
struct Work {
    machine: Machine,
    /// For each depth, as the text there ends elsewhere.
    known: Vec<Vec<Known>>,
    /// Counts the texts that were read, so that nothing known of one is taken for another.
    rounds: u32,
    parts: Vec<(Scope, Range<usize>)>,
    text: String,
}

/// An open rule, and where in this line it was opened.
#[derive(Clone)]
struct Open {
    frame: Arc<Frame>,
    entered: Option<usize>,
    anchor: Option<usize>,
}

struct Stack(Vec<Open>);

impl Stack {
    fn of(top: &Arc<Frame>) -> Self {
        let mut all = Vec::new();
        let mut next = Some(top);
        while let Some(frame) = next {
            all.push(Open {
                frame: Arc::clone(frame),
                entered: None,
                anchor: None,
            });
            next = frame.under.as_ref();
        }
        all.reverse();
        Self(all)
    }

    fn top(&self) -> &Open {
        // The grammar itself is never closed.
        &self.0[self.0.len() - 1]
    }

    fn pop(&mut self) {
        if self.0.len() > 1 {
            self.0.pop();
        }
    }

    fn change_top(&mut self, change: impl FnOnce(&mut Frame)) {
        let at = self.0.len() - 1;
        let old = &self.0[at].frame;
        let mut frame = Frame {
            under: old.under.clone(),
            end: old.end.clone(),
            ..**old
        };
        change(&mut frame);
        self.0[at].frame = Arc::new(frame);
    }

    /// Whether this rule was opened right here already.
    fn has(&self, rule: u32, entered: Option<usize>) -> bool {
        let here = self.0.iter().rev().take_while(|it| it.entered == entered);
        here.into_iter().any(|it| it.frame.rule == rule)
    }
}

type Taken = Vec<Option<Range<usize>>>;

struct Reading<'a> {
    grammar: &'a Grammar,
    work: &'a mut Work,
    /// Up to here all parts are known.
    last: usize,
}

impl Reading<'_> {
    fn tell(&mut self, scope: Scope, end: usize) {
        if self.last >= end {
            return;
        }
        let range = self.last..end;
        self.last = end;
        match self.work.parts.last_mut() {
            Some(before) if before.0 == scope => before.1.end = end,
            _ => self.work.parts.push((scope, range)),
        }
    }

    /// The first of what is wanted: which rule it begins, or that it ends one, and what it took.
    fn next(
        &mut self,
        text: &str,
        open: &Open,
        search: Search,
        (deep, round): (usize, u32),
    ) -> Result<Option<(u32, Taken)>, Tired> {
        let grammar = self.grammar;
        let work = &mut *self.work;
        let known = &mut work.known[deep];
        let mut best: Option<(usize, u32, &Source)> = None;
        for (index, rule) in grammar.wanted(open.frame.rule) {
            let own = open.frame.end.as_deref().filter(|_| *rule == END);
            let source = own.unwrap_or(&grammar.sources[*index as usize]);
            let Some(pattern) = source.pattern() else {
                continue;
            };
            // Nothing that begins later is of any use.
            let limit = best.as_ref().map_or(text.len() + 1, |it| it.0);
            let mut starts = search.from..limit;
            let is_kept = own.is_none() && !pattern.anchored;
            let kept = &mut known[*index as usize];
            if is_kept && kept.round == round {
                let at = kept.at as usize;
                if at >= search.from && at < limit {
                    best = Some((at, *rule, source));
                    continue;
                }
                if at >= limit && kept.at != pattern::NOWHERE {
                    continue;
                }
                starts.start = starts.start.max(kept.until as usize);
                if starts.is_empty() {
                    continue;
                }
            }
            let until = starts.end;
            let found = work.machine.find(pattern, text, starts, search)?;
            if is_kept {
                *kept = Known {
                    round,
                    until: found.unwrap_or(until) as u32,
                    at: found.map_or(pattern::NOWHERE, |it| it as u32),
                };
            }
            if let Some(at) = found {
                best = Some((at, *rule, source));
                if at == search.from {
                    break;
                }
            }
        }
        let Some((at, rule, source)) = best else {
            return Ok(None);
        };
        let Some(pattern) = source.pattern() else {
            return Ok(None);
        };
        // Only now it matters what its groups took.
        work.machine.fits(pattern, text, at, search)?;
        let groups = (0..pattern.groups()).map(|it| work.machine.group(it));
        Ok(Some((rule, groups.collect())))
    }

    /// Reads from one place to the end of a text.
    fn read(
        &mut self,
        text: &str,
        mut first_line: bool,
        mut at: usize,
        mut stack: Stack,
        whole: bool,
        deep: usize,
    ) -> Result<Stack, Tired> {
        let grammar = self.grammar;
        if self.work.known.len() <= deep {
            self.work.known.push(Vec::new());
        }
        let known = &mut self.work.known[deep];
        if known.len() < grammar.sources.len() {
            known.resize(grammar.sources.len(), Known::default());
        }
        self.work.rounds = self.work.rounds.wrapping_add(1);
        let round = self.work.rounds;
        let mut anchor = None;
        if whole {
            anchor = stack.top().frame.took_line.then_some(0);
            self.go_on(
                text,
                &mut first_line,
                &mut at,
                &mut stack,
                &mut anchor,
                deep,
            )?;
        }
        loop {
            let search = Search {
                from: at,
                first_line,
                goes_on: anchor == Some(at),
            };
            let Some((rule, taken)) = self.next(text, stack.top(), search, (deep, round))? else {
                self.tell(stack.top().frame.content, text.len());
                return Ok(stack);
            };
            let Some(all) = taken[0].clone() else {
                return Ok(stack);
            };
            let moved = all.end > at;
            if rule == END {
                self.tell(stack.top().frame.content, all.start);
                stack.change_top(|it| it.content = it.name);
                let own = &grammar.rules[stack.top().frame.rule as usize];
                if let Rule::Span { ended, .. } = own {
                    self.groups(text, first_line, &stack, ended, &taken, deep)?;
                }
                self.tell(stack.top().frame.content, all.end);
                let closed = stack.top().clone();
                if !moved && closed.entered == Some(at) {
                    // It was opened and closed in the same place, and would be forever.
                    self.tell(closed.frame.content, text.len());
                    return Ok(stack);
                }
                stack.pop();
                anchor = closed.anchor;
            } else {
                self.tell(stack.top().frame.content, all.start);
                let own = &grammar.rules[rule as usize];
                let name = self.scope(stack.top().frame.content, own.name(), text, &taken);
                let is_open_here = stack.has(rule, Some(at));
                let under = Arc::clone(&stack.top().frame);
                if stack.0.len() >= DEEPEST {
                    return Err(Tired);
                }
                stack.0.push(Open {
                    frame: Arc::new(Frame {
                        under: Some(under),
                        rule,
                        end: None,
                        name,
                        content: name,
                        took_line: all.end == text.len(),
                    }),
                    entered: Some(at),
                    anchor,
                });
                let (begun, content, end) = match own {
                    Rule::Span {
                        begun,
                        content,
                        end,
                        ..
                    } => (begun, content, end),
                    Rule::While {
                        begun,
                        content,
                        goes_on,
                        ..
                    } => (begun, content, goes_on),
                    _ => {
                        if let Rule::Match { captures, .. } = own {
                            self.groups(text, first_line, &stack, captures, &taken, deep)?;
                        }
                        self.tell(name, all.end);
                        stack.pop();
                        if !moved {
                            stack.pop();
                            self.tell(stack.top().frame.content, text.len());
                            return Ok(stack);
                        }
                        (at, first_line) = (all.end, false);
                        continue;
                    }
                };
                self.groups(text, first_line, &stack, begun, &taken, deep)?;
                self.tell(name, all.end);
                anchor = Some(all.end);
                let content = self.scope(name, content, text, &taken);
                let end = end
                    .repeats
                    .then(|| grammar.resolved(end.source, text, &taken));
                stack.change_top(|it| (it.content, it.end) = (content, end));
                if !moved && is_open_here {
                    stack.pop();
                    self.tell(stack.top().frame.content, text.len());
                    return Ok(stack);
                }
            }
            if moved {
                (at, first_line) = (all.end, false);
            }
        }
    }

    /// Closes the rules that only go on while a line begins with something, when this one does not.
    fn go_on(
        &mut self,
        text: &str,
        first_line: &mut bool,
        at: &mut usize,
        stack: &mut Stack,
        anchor: &mut Option<usize>,
        deep: usize,
    ) -> Result<(), Tired> {
        let grammar = self.grammar;
        for place in 0..stack.0.len() {
            let frame = Arc::clone(&stack.0[place].frame);
            let own = &grammar.rules[frame.rule as usize];
            let Rule::While {
                goes_on, went_on, ..
            } = own
            else {
                continue;
            };
            let source = frame.end.as_deref();
            let source = source.unwrap_or(&grammar.sources[goes_on.source as usize]);
            let search = Search {
                from: *at,
                first_line: *first_line,
                goes_on: *anchor == Some(*at),
            };
            let machine = &mut self.work.machine;
            let found = match source.pattern() {
                Some(pattern) => machine
                    .find(pattern, text, *at..text.len() + 1, search)?
                    .map(|_| (0..pattern.groups()).map(|it| machine.group(it)).collect()),
                None => None,
            };
            let Some(taken): Option<Taken> = found else {
                stack.0.truncate(place.max(1));
                return Ok(());
            };
            let Some(all) = taken[0].clone() else {
                return Ok(());
            };
            self.tell(frame.content, all.start);
            let own = Stack(stack.0[..=place].to_vec());
            self.groups(text, *first_line, &own, went_on, &taken, deep)?;
            self.tell(frame.content, all.end);
            *anchor = Some(all.end);
            if all.end > *at {
                (*at, *first_line) = (all.end, false);
            }
        }
        Ok(())
    }

    /// Tells what groups took by the names they have.
    fn groups(
        &mut self,
        text: &str,
        first_line: bool,
        stack: &Stack,
        captures: &Captures,
        taken: &Taken,
        deep: usize,
    ) -> Result<(), Tired> {
        let Some(whole) = taken[0].clone() else {
            return Ok(());
        };
        let base = stack.top().frame.content;
        let mut open: Vec<(Scope, usize)> = Vec::new();
        for (capture, range) in captures.iter().zip(taken) {
            let (Some(capture), Some(range)) = (capture, range) else {
                continue;
            };
            if range.is_empty() {
                continue;
            }
            if range.start > whole.end {
                break;
            }
            while let Some((scope, end)) = open.pop_if(|it| it.1 <= range.start) {
                self.tell(scope, end);
            }
            let around = open.last().map_or(base, |it| it.0);
            self.tell(around, range.start);
            if let Some(rule) = capture.inner {
                let name = self.scope(base, &capture.name, text, taken);
                let content = self.scope(name, &capture.content, text, taken);
                if deep >= INNER {
                    self.tell(content, range.end);
                    continue;
                }
                let mut inner = Stack(stack.0.clone());
                inner.0.push(Open {
                    frame: Arc::new(Frame {
                        under: Some(Arc::clone(&stack.top().frame)),
                        rule,
                        end: None,
                        name,
                        content,
                        took_line: false,
                    }),
                    entered: Some(range.start),
                    anchor: None,
                });
                let first = first_line && range.start == 0;
                let part = &text[..range.end];
                self.read(part, first, range.start, inner, false, deep + 1)?;
                continue;
            }
            if capture.name.text.is_some() {
                let own = self.scope(around, &capture.name, text, taken);
                open.push((own, range.end));
            }
        }
        while let Some((scope, end)) = open.pop() {
            self.tell(scope, end);
        }
        Ok(())
    }

    /// What something is called within another, with what was found filled in.
    fn scope(&self, base: Scope, name: &Name, text: &str, taken: &Taken) -> Scope {
        let Some(own) = name.text.as_deref() else {
            return base;
        };
        if !name.varies {
            return base.with(own);
        }
        base.with(&filled(own, text, taken))
    }
}

/// Fills in `$1` and `${1:/downcase}`.
fn filled(name: &str, text: &str, taken: &Taken) -> String {
    let mut all = String::with_capacity(name.len() + 16);
    let mut rest = name;
    while let Some(at) = rest.find('$') {
        all += &rest[..at];
        rest = &rest[at + 1..];
        let braced = rest.strip_prefix('{');
        let own = braced.unwrap_or(rest);
        let digits = own.len() - own.trim_start_matches(|it: char| it.is_ascii_digit()).len();
        let after = &own[digits..];
        let (change, after) = match braced {
            None => (None, Some(after)),
            Some(_) => match after.strip_prefix(":/downcase}") {
                Some(after) => (Some(false), Some(after)),
                None => (Some(true), after.strip_prefix(":/upcase}")),
            },
        };
        let Some(after) = after.filter(|_| digits > 0) else {
            all.push('$');
            continue;
        };
        let group = own[..digits].parse::<usize>().ok();
        let found = group.and_then(|it| taken.get(it)?.clone());
        // A dot at the beginning would make another name of it.
        let found = found.map_or("", |it| text[it].trim_start_matches('.'));
        all += &match change {
            Some(false) => found.to_lowercase(),
            Some(true) => found.to_uppercase(),
            None => found.to_owned(),
        };
        rest = after;
    }
    all + rest
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Every kind of rule, as small as possible.
    fn small() -> Vec<Value> {
        let own = json!({
            "scopeName": "source.small",
            "patterns": [
                { "include": "#comment" }, { "include": "#binding" }, { "include": "#text" },
                { "include": "#quote" }, { "include": "source.other#tag" },
                { "include": "source.nowhere" }, { "include": "#list" }, { "include": "#number" },
            ],
            "repository": {
                "comment": { "name": "comment", "begin": r"/\*", "end": r"\*/" },
                "binding": {
                    "match": r"\b(let)\s+(\w+)\s*=\s*([^;]*)",
                    "captures": {
                        "1": { "name": "keyword" },
                        "2": { "name": "variable.${2:/downcase}" },
                        "3": { "patterns": [{ "include": "#number" }, { "include": "#comment" }] },
                    },
                },
                "number": { "name": "number", "match": r"\b\d+\b" },
                "text": {
                    "begin": r"<<([\w+]+)$",
                    "end": r"^\1$",
                    "contentName": "string",
                    "beginCaptures": { "1": { "name": "label" } },
                    "endCaptures": { "0": { "name": "label" } },
                },
                "quote": {
                    "name": "quote",
                    "begin": "^(>) ?",
                    "while": "^(>) ?",
                    "captures": { "1": { "name": "mark" } },
                    "patterns": [{ "include": "$self" }],
                },
                "list": {
                    "name": "list",
                    "begin": r"\[",
                    "end": r"\]",
                    "applyEndPatternLast": 1,
                    "patterns": [
                        { "name": "escape", "match": r"\]\]" },
                        { "include": "$self" },
                    ],
                },
            },
        });
        let other = json!({
            "scopeName": "source.other",
            "patterns": [],
            "repository": {
                "tag": {
                    "name": "tag.$1",
                    "begin": r"<(\w+)>",
                    "end": r"</(\1)>",
                    "patterns": [{ "include": "$base" }],
                },
            },
        });
        vec![own, other]
    }

    /// The parts of a line that have a name.
    fn read(grammar: &Grammar, line: &str, before: Option<&State>) -> (String, State) {
        let mut all = Vec::new();
        let after = grammar.line(line, before, |scope, range| {
            let names = scope.path()[1..].join(" ");
            if !names.is_empty() {
                all.push(format!("{} = {names}", &line[range]));
            }
        });
        (all.join(" | "), after.unwrap())
    }

    /// The right column is what VS Code's own engine makes of the left one.
    #[test]
    fn reads_like_vs_code() {
        let grammar = Grammar::new(&small()).unwrap();
        assert!(grammar.nonsense().is_empty());
        let lines = [
            (
                "let Size = 12; 7",
                "let = keyword | Size = variable.size | 12 = number | 7 = number",
            ),
            ("/* 7", "/* 7 = comment"),
            ("7 */ 7", "7 */ = comment | 7 = number"),
            ("<<A+B", "A+B = label"),
            ("let x = 1", "let x = 1 = string"),
            ("AAB", "AAB = string"),
            ("A+B", "A+B = label"),
            (
                "> 7 /* open",
                "> = quote mark |   = quote | 7 = quote number |   = quote | /* open = quote comment",
            ),
            ("> 7", "> = quote mark |   = quote | 7 = quote comment"),
            ("7", "7 = number"),
            (
                "[7 ]] <b>7 [</b> ]</b>] 7",
                "[ = list | 7 = list number |   = list | ]] = list escape |   = list \
                 | <b> = list tag.b | 7 = list tag.b number |   = list tag.b \
                 | [</b> ] = list tag.b list | </b> = list tag.b | ] = list | 7 = number",
            ),
            (
                "let x = /* 5; 7",
                "let = keyword | x = variable.x | /* 5 = comment | 7 = number",
            ),
            ("é 8 <<A", "8 = number | A = label"),
            ("7", "7 = string"),
        ];
        let mut state = None;
        for (line, wanted) in lines {
            let (seen, after) = read(&grammar, line, state.as_ref());
            assert_eq!(seen, wanted, "{line}");
            state = Some(after);
        }
    }

    /// An editor stops reading again once a line ends as it did before.
    #[test]
    fn knows_the_same_state_again() {
        let grammar = Grammar::new(&small()).unwrap();
        let after = |line, before: Option<&State>| read(&grammar, line, before).1;
        let nothing = after("", None);
        assert!(after("7", Some(&nothing)) == nothing);
        let open = after("/* a", Some(&nothing));
        assert!(open != nothing && open == after("7 /* b", None));
        assert!(after("*/", Some(&open)) == nothing);
        // What ends it differs.
        assert!(after("<<A", None) != after("<<B", None));
        assert!(after("<<A", None) == after("7 <<A", None));
    }

    /// Whatever a grammar or a text holds, reading it comes to an end.
    #[test]
    fn always_comes_to_an_end() {
        let grammar = Grammar::new(&[json!({
            "scopeName": "source.odd",
            "patterns": [
                { "match": "(a+)+$", "name": "slow" },
                { "match": "", "name": "empty" },
                { "begin": "(?=b)", "end": "(?=b)", "patterns": [{ "include": "$self" }] },
                { "begin": "(?=c)", "end": "never", "patterns": [{ "include": "$self" }] },
                { "match": "(", "name": "broken" },
            ],
        })])
        .unwrap();
        assert_eq!(grammar.nonsense(), ["("]);
        let long = "a".repeat(LONGEST + 1);
        for line in ["", "b", "bb c b", "c", "\u{0}é中😀"] {
            assert!(grammar.line(line, None, |_, _| ()).is_some(), "{line}");
        }
        let _ = grammar.line(&format!("{}b", "a".repeat(200)), None, |_, _| ());
        let mut parts = 0;
        assert!(grammar.line(&long, None, |_, _| parts += 1).is_some());
        assert_eq!(parts, 0);
        assert!(Grammar::new(&[json!({ "patterns": [] })]).is_none());
        assert!(Grammar::new(&[]).is_none());
    }
}
