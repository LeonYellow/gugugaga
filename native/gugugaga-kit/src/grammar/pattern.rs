//! Patterns made into small programs. They are run on one line at a time and take the first way that
//! fits, as Oniguruma does. A program that finds no end is stopped after so many steps.

use std::ops::Range;

use super::letters::{folded, is_word};
use super::syntax::{parse, How, Node, One, Spot, ENDLESS};

/// No place at all.
pub const NOWHERE: u32 = u32::MAX;
/// What is repeated a few times is written out, as long as it takes no more than this.
const WRITTEN: usize = 90;
/// No pattern needs a program that long.
const LONGEST: usize = 20_000;
/// So deep may looks within looks go while a program runs.
const DEEPEST: u32 = 60;

/// It took too many steps.
#[derive(Debug, PartialEq, Eq)]
pub struct Tired;

type Bytes = [u64; 4];

#[derive(Clone, Debug)]
struct Run {
    one: One,
    least: u32,
    most: u32,
    how: How,
}

#[derive(Clone, Copy, Debug)]
enum Op {
    One(u32),
    Char(char),
    /// Several plain letters, from `Program::text`.
    Text(u32, u32),
    /// The same letter over and over.
    Run(u32),
    /// Goes on, and comes back to the other place if that leads nowhere.
    Try(u32),
    /// The same the other way round.
    Skip(u32),
    Jump(u32),
    /// Goes elsewhere when the next byte is not among these.
    Peek(u32, u32),
    Save(u32),
    /// Keeps where a round began, and leaves the loop when one got nowhere.
    Begin(u32),
    Moved(u32, u32),
    /// Rounds that are counted: none yet, one more, and whether another one follows.
    Reset(u32),
    Count(u32),
    Again {
        slot: u32,
        least: u32,
        most: u32,
        lazy: bool,
        out: u32,
    },
    At(Spot),
    /// The letter before is one of these, or is not.
    Before(u32, bool),
    Ahead {
        not: bool,
        after: u32,
    },
    Behind {
        not: bool,
        after: u32,
        least: u32,
        most: u32,
    },
    Atomic(u32),
    /// A look behind ends right where it began.
    Here,
    Same(u32),
    Has(u32, u32),
    Call(u32),
    Return,
    Keep,
    Done,
}

pub struct Pattern {
    ops: Vec<Op>,
    ones: Vec<One>,
    runs: Vec<Run>,
    text: String,
    peeks: Vec<Bytes>,
    sames: Vec<(Vec<u32>, bool)>,
    /// The places of groups, and after them those loops need.
    slots: usize,
    groups: u32,
    /// What it can begin with, if it has to begin with something.
    first: Option<Bytes>,
    begins: Option<Spot>,
    /// What is found depends on where the search began, or on the line being the first.
    pub anchored: bool,
}

impl std::fmt::Debug for Pattern {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "Pattern({} steps)", self.ops.len())
    }
}

// ---- what a pattern can begin with ----

fn add_byte(all: &mut Bytes, byte: u8) {
    all[usize::from(byte) / 64] |= 1 << (byte % 64);
}

fn has_byte(all: &Bytes, byte: u8) -> bool {
    all[usize::from(byte) / 64] >> (byte % 64) & 1 == 1
}

fn add_letter(all: &mut Bytes, letter: char) {
    add_byte(all, letter.encode_utf8(&mut [0; 4]).as_bytes()[0]);
}

fn add_wide(all: &mut Bytes) {
    (all[2], all[3]) = (u64::MAX, u64::MAX);
}

fn begins_one(one: &One, all: &mut Bytes) {
    match one {
        One::Char(letter) => add_letter(all, *letter),
        One::Fold(letter) => folded(*letter)
            .into_iter()
            .for_each(|it| add_letter(all, it)),
        One::Any | One::Whole => {
            *all = [u64::MAX; 4];
            if *one == One::Any {
                all[0] &= !(1 << b'\n');
            }
        }
        One::Set(set) => {
            all[0] |= set.plain() as u64;
            all[1] |= (set.plain() >> 64) as u64;
            if set.is_wide() {
                add_wide(all);
            }
        }
    }
}

/// Collects the bytes something can begin with. True when it may also be nothing at all.
fn begins_with(node: &Node, all: &mut Bytes) -> bool {
    match node {
        Node::One(one) => {
            begins_one(one, all);
            false
        }
        Node::All(nodes) => nodes.iter().all(|it| begins_with(it, all)),
        Node::Either(nodes) => {
            let may_be_nothing = nodes.iter().map(|it| begins_with(it, all));
            may_be_nothing.fold(false, |any, one| any | one)
        }
        Node::Repeat(inner, least, most, _) => *most == 0 || begins_with(inner, all) || *least == 0,
        // What has to follow here has to begin here.
        Node::Group(_, inner) | Node::Atomic(inner) | Node::Ahead(false, inner) => {
            begins_with(inner, all)
        }
        Node::If(_, yes, no) => begins_with(yes, all) | begins_with(no, all),
        Node::Call(_) => {
            *all = [u64::MAX; 4];
            true
        }
        _ => true,
    }
}

/// The only place where something can begin, if there is just one.
fn place(node: &Node) -> Option<Spot> {
    match node {
        Node::At(spot @ (Spot::LineStart | Spot::TextStart | Spot::SearchStart)) => Some(*spot),
        Node::All(nodes) => place(nodes.first()?),
        Node::Group(_, inner) | Node::Atomic(inner) => place(inner),
        Node::Either(nodes) => {
            let first = place(nodes.first()?)?;
            nodes
                .iter()
                .all(|it| place(it) == Some(first))
                .then_some(first)
        }
        _ => None,
    }
}

/// How many letters something takes, at least and at most.
fn width(node: &Node) -> (u32, u32) {
    let add = |a: u32, b: u32| a.saturating_add(b);
    match node {
        Node::One(_) => (1, 1),
        Node::All(nodes) => {
            let all = nodes.iter().map(width);
            all.fold((0, 0), |a, b| (add(a.0, b.0), add(a.1, b.1)))
        }
        Node::Either(nodes) => {
            let all = nodes.iter().map(width);
            all.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
                .unwrap_or((0, 0))
        }
        Node::Repeat(inner, least, most, _) => {
            let (low, high) = width(inner);
            (low.saturating_mul(*least), high.saturating_mul(*most))
        }
        Node::Group(_, inner) | Node::Atomic(inner) => width(inner),
        Node::If(_, yes, no) => {
            let (a, b) = (width(yes), width(no));
            (a.0.min(b.0), a.1.max(b.1))
        }
        Node::Again(..) | Node::Call(_) => (0, ENDLESS),
        _ => (0, 0),
    }
}

/// About how many steps something takes.
fn size(node: &Node) -> usize {
    match node {
        Node::Nothing => 0,
        Node::All(nodes) => nodes.iter().map(size).sum(),
        Node::Either(nodes) => nodes.iter().map(|it| size(it) + 3).sum(),
        Node::Repeat(inner, least, most, _) => {
            let copies = if *most == ENDLESS { *least + 1 } else { *most };
            match size(inner) {
                1 => 1,
                own => (own + 2).saturating_mul(copies as usize).min(WRITTEN + own),
            }
        }
        Node::Group(_, inner)
        | Node::Atomic(inner)
        | Node::Ahead(_, inner)
        | Node::Behind(_, inner) => size(inner) + 2,
        Node::If(_, yes, no) => size(yes) + size(no) + 2,
        _ => 1,
    }
}

// ---- making the program ----

struct Maker {
    pattern: Pattern,
    /// The groups that are called, and where each of them is.
    called: Vec<(u32, Option<u32>)>,
    calls: Vec<(usize, u32)>,
}

fn find_calls(node: &Node, all: &mut Vec<(u32, Option<u32>)>) {
    match node {
        Node::Call(own) => {
            if !all.iter().any(|it| it.0 == *own) {
                all.push((*own, None));
            }
        }
        Node::All(nodes) | Node::Either(nodes) => nodes.iter().for_each(|it| find_calls(it, all)),
        Node::Repeat(inner, ..)
        | Node::Group(_, inner)
        | Node::Atomic(inner)
        | Node::Ahead(_, inner)
        | Node::Behind(_, inner) => find_calls(inner, all),
        Node::If(_, yes, no) => {
            find_calls(yes, all);
            find_calls(no, all);
        }
        _ => {}
    }
}

fn find_group(node: &Node, wanted: u32) -> Option<&Node> {
    match node {
        Node::Group(own, _) if *own == wanted => Some(node),
        Node::All(nodes) | Node::Either(nodes) => {
            nodes.iter().find_map(|it| find_group(it, wanted))
        }
        Node::Repeat(inner, ..)
        | Node::Group(_, inner)
        | Node::Atomic(inner)
        | Node::Ahead(_, inner)
        | Node::Behind(_, inner) => find_group(inner, wanted),
        Node::If(_, yes, no) => find_group(yes, wanted).or_else(|| find_group(no, wanted)),
        _ => None,
    }
}

impl Maker {
    fn here(&self) -> u32 {
        self.pattern.ops.len() as u32
    }

    fn add(&mut self, op: Op) -> usize {
        self.pattern.ops.push(op);
        self.pattern.ops.len() - 1
    }

    fn slot(&mut self) -> u32 {
        self.pattern.slots += 1;
        self.pattern.slots as u32 - 1
    }

    /// Fills in where a step leads, once that is known.
    fn lead(&mut self, at: usize, place: u32) {
        match &mut self.pattern.ops[at] {
            Op::Try(to)
            | Op::Skip(to)
            | Op::Jump(to)
            | Op::Peek(_, to)
            | Op::Moved(_, to)
            | Op::Again { out: to, .. }
            | Op::Ahead { after: to, .. }
            | Op::Behind { after: to, .. }
            | Op::Atomic(to)
            | Op::Has(_, to)
            | Op::Call(to) => *to = place,
            _ => {}
        }
    }

    fn one(&mut self, one: &One) -> u32 {
        let known = self.pattern.ones.iter().position(|it| it == one);
        known.unwrap_or_else(|| {
            self.pattern.ones.push(one.clone());
            self.pattern.ones.len() - 1
        }) as u32
    }

    fn write(&mut self, node: &Node) -> Result<(), &'static str> {
        if self.pattern.ops.len() > LONGEST {
            return Err("too long");
        }
        match node {
            Node::Nothing => {}
            Node::One(One::Char(letter)) => {
                self.add(Op::Char(*letter));
            }
            Node::One(one) => {
                let one = self.one(one);
                self.add(Op::One(one));
            }
            Node::All(nodes) => self.write_all(nodes)?,
            Node::Either(nodes) => self.write_either(nodes)?,
            Node::Repeat(inner, least, most, how) => self.repeat(inner, *least, *most, *how)?,
            Node::Group(own, inner) => {
                if self.called.iter().any(|it| it.0 == *own) {
                    let at = self.add(Op::Call(0));
                    self.calls.push((at, *own));
                } else {
                    self.add(Op::Save(own * 2));
                    self.write(inner)?;
                    self.add(Op::Save(own * 2 + 1));
                }
            }
            Node::Call(own) => {
                let at = self.add(Op::Call(0));
                self.calls.push((at, *own));
            }
            Node::Ahead(not, inner) => {
                let look = self.add(Op::Ahead {
                    not: *not,
                    after: 0,
                });
                self.within(look, inner, Op::Done)?;
            }
            Node::Behind(not, inner) => {
                if let Node::One(one) = &**inner {
                    let one = self.one(one);
                    self.add(Op::Before(one, *not));
                    return Ok(());
                }
                let (least, most) = width(inner);
                let after = 0;
                let not = *not;
                let look = self.add(Op::Behind {
                    not,
                    after,
                    least,
                    most,
                });
                self.within(look, inner, Op::Here)?;
            }
            Node::Atomic(inner) => {
                let step = self.add(Op::Atomic(0));
                self.within(step, inner, Op::Done)?;
            }
            Node::Again(groups, fold) => {
                self.pattern.sames.push((groups.clone(), *fold));
                self.add(Op::Same(self.pattern.sames.len() as u32 - 1));
            }
            Node::If(own, yes, no) => {
                let has = self.add(Op::Has(*own, 0));
                self.write(yes)?;
                let end = self.add(Op::Jump(0));
                self.lead(has, self.here());
                self.write(no)?;
                self.lead(end, self.here());
            }
            Node::At(spot) => {
                self.pattern.anchored |= matches!(spot, Spot::TextStart | Spot::SearchStart);
                self.add(Op::At(*spot));
            }
            Node::Keep => {
                self.add(Op::Keep);
            }
        }
        Ok(())
    }

    /// Something with an end of its own, after which it goes on elsewhere.
    fn within(&mut self, step: usize, inner: &Node, end: Op) -> Result<(), &'static str> {
        self.write(inner)?;
        self.add(end);
        self.lead(step, self.here());
        Ok(())
    }

    fn write_all(&mut self, nodes: &[Node]) -> Result<(), &'static str> {
        let plain = |it: &Node| match it {
            Node::One(One::Char(letter)) => Some(*letter),
            _ => None,
        };
        let mut at = 0;
        while at < nodes.len() {
            let letters: String = nodes[at..].iter().map_while(plain).collect();
            let count = letters.chars().count();
            if count > 1 {
                let from = self.pattern.text.len() as u32;
                self.add(Op::Text(from, from + letters.len() as u32));
                self.pattern.text += &letters;
                at += count;
            } else {
                self.write(&nodes[at])?;
                at += 1;
            }
        }
        Ok(())
    }

    fn write_either(&mut self, nodes: &[Node]) -> Result<(), &'static str> {
        let mut ends = Vec::new();
        for (at, node) in nodes.iter().enumerate() {
            let is_last = at + 1 == nodes.len();
            // Most of them can be told apart by the first letter.
            let mut bytes = [0; 4];
            let peek = (!is_last && !begins_with(node, &mut bytes)).then(|| {
                let known = self.pattern.peeks.iter().position(|it| *it == bytes);
                let known = known.unwrap_or_else(|| {
                    self.pattern.peeks.push(bytes);
                    self.pattern.peeks.len() - 1
                });
                self.add(Op::Peek(known as u32, 0))
            });
            let other = (!is_last).then(|| self.add(Op::Try(0)));
            self.write(node)?;
            if !is_last {
                ends.push(self.add(Op::Jump(0)));
            }
            for step in peek.into_iter().chain(other) {
                self.lead(step, self.here());
            }
        }
        for end in ends {
            self.lead(end, self.here());
        }
        Ok(())
    }

    fn repeat(
        &mut self,
        inner: &Node,
        least: u32,
        most: u32,
        how: How,
    ) -> Result<(), &'static str> {
        if most == 0 {
            return Ok(());
        }
        if let Node::One(one) = inner {
            let one = one.clone();
            self.pattern.runs.push(Run {
                one,
                least,
                most,
                how,
            });
            self.add(Op::Run(self.pattern.runs.len() as u32 - 1));
            return Ok(());
        }
        if how == How::Possessive {
            let step = self.add(Op::Atomic(0));
            self.repeat(inner, least, most, How::Greedy)?;
            self.add(Op::Done);
            self.lead(step, self.here());
            return Ok(());
        }
        let lazy = how == How::Lazy;
        let turn = |out: u32| if lazy { Op::Skip(out) } else { Op::Try(out) };
        let copies = if most == ENDLESS { least + 1 } else { most };
        if copies > 2 && size(inner).saturating_mul(copies as usize) > WRITTEN {
            return self.counted(inner, least, most, lazy);
        }
        let mut outs = Vec::new();
        for _ in 0..least {
            self.write(inner)?;
        }
        if most == ENDLESS {
            let top = self.here();
            outs.push(self.add(turn(0)));
            let may_be_nothing = width(inner).0 == 0;
            let slot = may_be_nothing.then(|| self.slot());
            if let Some(slot) = slot {
                self.add(Op::Begin(slot));
            }
            self.write(inner)?;
            if let Some(slot) = slot {
                outs.push(self.add(Op::Moved(slot, 0)));
            }
            self.add(Op::Jump(top));
        } else {
            for _ in least..most {
                outs.push(self.add(turn(0)));
                self.write(inner)?;
            }
        }
        for out in outs {
            self.lead(out, self.here());
        }
        Ok(())
    }

    fn counted(
        &mut self,
        inner: &Node,
        least: u32,
        most: u32,
        lazy: bool,
    ) -> Result<(), &'static str> {
        let (slot, begun) = (self.slot(), self.slot());
        self.add(Op::Reset(slot));
        let top = self.add(Op::Again {
            slot,
            least,
            most,
            lazy,
            out: 0,
        });
        self.add(Op::Count(slot));
        self.add(Op::Begin(begun));
        self.write(inner)?;
        let moved = self.add(Op::Moved(begun, 0));
        self.add(Op::Jump(top as u32));
        self.lead(top, self.here());
        // Rounds that get nowhere are as good as all that are missing.
        self.lead(moved, self.here());
        Ok(())
    }

    /// What was taken is never given back where the next letter could not be one of it.
    fn settle(&mut self) {
        for at in 0..self.pattern.ops.len() {
            let Op::Run(run) = self.pattern.ops[at] else {
                continue;
            };
            let next = self.pattern.ops[at + 1..].iter();
            let next = next.copied().find(|it| !matches!(it, Op::Save(_)));
            let next = match next {
                Some(Op::Char(letter)) => Some(letter),
                Some(Op::Text(from, _)) => self.pattern.text[from as usize..].chars().next(),
                _ => None,
            };
            let run = &mut self.pattern.runs[run as usize];
            if run.how == How::Greedy && next.is_some_and(|it| !fits(&run.one, it)) {
                run.how = How::Possessive;
            }
        }
    }
}

fn fits(one: &One, letter: char) -> bool {
    match one {
        One::Char(own) => *own == letter,
        One::Fold(own) => folded(letter).contains(own) || folded(*own).contains(&letter),
        One::Any => letter != '\n',
        One::Whole => true,
        One::Set(set) => set.has(letter),
    }
}

impl Pattern {
    pub fn new(text: &str) -> Result<Self, &'static str> {
        let (node, groups) = parse(text)?;
        let mut called = Vec::new();
        find_calls(&node, &mut called);
        let mut first = [0; 4];
        let may_be_nothing = begins_with(&node, &mut first);
        let mut maker = Maker {
            pattern: Self {
                ops: Vec::new(),
                ones: Vec::new(),
                runs: Vec::new(),
                text: String::new(),
                peeks: Vec::new(),
                sames: Vec::new(),
                slots: (groups as usize + 1) * 2,
                groups,
                first: (!may_be_nothing).then_some(first),
                begins: place(&node),
                anchored: false,
            },
            called,
            calls: Vec::new(),
        };
        maker.write(&node)?;
        maker.add(Op::Done);
        for at in 0..maker.called.len() {
            let own = maker.called[at].0;
            maker.called[at].1 = Some(maker.here());
            if own == 0 {
                maker.write(&node)?;
            } else {
                let Some(Node::Group(_, inner)) = find_group(&node, own) else {
                    return Err("an unknown group");
                };
                maker.add(Op::Save(own * 2));
                maker.write(inner)?;
                maker.add(Op::Save(own * 2 + 1));
            }
            maker.add(Op::Return);
        }
        for (at, own) in std::mem::take(&mut maker.calls) {
            let place = maker.called.iter().find(|it| it.0 == own);
            maker.lead(at, place.and_then(|it| it.1).unwrap_or(0));
        }
        maker.settle();
        let mut pattern = maker.pattern;
        pattern.ops.shrink_to_fit();
        pattern.ones.shrink_to_fit();
        pattern.runs.shrink_to_fit();
        Ok(pattern)
    }

    pub fn groups(&self) -> usize {
        self.groups as usize + 1
    }
}

// ---- running it ----

#[derive(Clone, Copy, Debug)]
enum Way {
    Step {
        at: u32,
        pc: u32,
        call: u32,
    },
    /// Letters that can be given back, one after the other.
    Less {
        from: u32,
        to: u32,
        pc: u32,
        call: u32,
    },
    /// One more letter that can be taken.
    More {
        at: u32,
        left: u32,
        pc: u32,
        call: u32,
    },
    /// Puts back what a slot held.
    Slot(u32, u32),
}

/// What it takes to run patterns. It is kept, so that no memory has to be found for it each time.
#[derive(Default)]
pub struct Machine {
    slots: Vec<u32>,
    ways: Vec<Way>,
    calls: Vec<(u32, u32)>,
    /// So many steps are left.
    pub steps: u32,
}

/// How a search is done.
#[derive(Clone, Copy, Debug)]
pub struct Search {
    /// Where it begins, which is where `\G` fits, unless that is not wanted.
    pub from: usize,
    pub first_line: bool,
    pub goes_on: bool,
}

fn letter_at(text: &str, at: usize) -> Option<char> {
    let first = *text.as_bytes().get(at)?;
    if first < 0x80 {
        return Some(char::from(first));
    }
    text.get(at..)?.chars().next()
}

fn start_before(text: &str, at: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = at - 1;
    while at > 0 && bytes[at] & 0xc0 == 0x80 {
        at -= 1;
    }
    at
}

fn letter_before(text: &str, at: usize) -> Option<char> {
    (at > 0).then(|| letter_at(text, start_before(text, at)))?
}

fn is_at(spot: Spot, text: &str, at: usize, search: Search) -> bool {
    let bytes = text.as_bytes();
    let end = at == bytes.len();
    match spot {
        Spot::LineStart => at == 0 || (!end && bytes[at - 1] == b'\n'),
        Spot::LineEnd => end || bytes[at] == b'\n',
        Spot::TextStart => at == 0 && search.first_line,
        Spot::TextEnd => end,
        Spot::LastLine => end || (bytes[at] == b'\n' && at + 1 == bytes.len()),
        Spot::SearchStart => at == search.from && search.goes_on,
        Spot::Border | Spot::NoBorder => {
            let before = letter_before(text, at).is_some_and(is_word);
            let after = letter_at(text, at).is_some_and(is_word);
            (before != after) == (spot == Spot::Border)
        }
    }
}

/// How many letters of a kind stand here, at most so many, and where they end.
fn count(one: &One, text: &str, mut at: usize, most: u32) -> (u32, usize) {
    let mut taken = 0;
    while taken < most {
        let Some(letter) = letter_at(text, at).filter(|it| fits(one, *it)) else {
            break;
        };
        at += letter.len_utf8();
        taken += 1;
    }
    (taken, at)
}

struct Job<'a> {
    pattern: &'a Pattern,
    text: &'a str,
    search: Search,
}

impl Machine {
    /// Where the pattern is found first, beginning at one of these places.
    pub fn find(
        &mut self,
        pattern: &Pattern,
        text: &str,
        starts: Range<usize>,
        search: Search,
    ) -> Result<Option<usize>, Tired> {
        let bytes = text.as_bytes();
        let only = match pattern.begins {
            Some(Spot::SearchStart) => Some(search.from),
            // There is only one line in a line.
            Some(_) => Some(0),
            None => None,
        };
        let mut at = starts.start;
        if let Some(only) = only {
            if !starts.contains(&only) {
                return Ok(None);
            }
            at = only;
        }
        while at < starts.end {
            if let Some(first) = &pattern.first {
                // Most places are passed by without a closer look.
                let rest = &bytes[at.min(bytes.len())..starts.end.min(bytes.len())];
                match rest.iter().position(|it| has_byte(first, *it)) {
                    Some(next) => at += next,
                    None => return Ok(None),
                }
            }
            if text.is_char_boundary(at) && self.fits(pattern, text, at, search)? {
                return Ok(Some(at));
            }
            if only.is_some() {
                break;
            }
            at += 1;
        }
        Ok(None)
    }

    /// Whether the pattern fits right here. Afterwards [`Self::group`] says what it took.
    pub fn fits(
        &mut self,
        pattern: &Pattern,
        text: &str,
        at: usize,
        search: Search,
    ) -> Result<bool, Tired> {
        self.slots.clear();
        self.slots.resize(pattern.slots, NOWHERE);
        self.ways.clear();
        self.calls.clear();
        self.slots[0] = at as u32;
        let job = Job {
            pattern,
            text,
            search,
        };
        let end = self.run(&job, 0, at, at, 0)?;
        self.slots[1] = end.map_or(NOWHERE, |it| it as u32);
        Ok(end.is_some())
    }

    /// What a group took, if anything.
    pub fn group(&self, group: usize) -> Option<Range<usize>> {
        let (from, to) = (self.slots[group * 2], self.slots[group * 2 + 1]);
        (from != NOWHERE && to != NOWHERE).then(|| from as usize..(to as usize).max(from as usize))
    }

    fn set(&mut self, slot: u32, value: u32) {
        let old = std::mem::replace(&mut self.slots[slot as usize], value);
        self.ways.push(Way::Slot(slot, old));
    }

    /// Forgets the other ways since then, but not how to take back what was noted.
    fn decide(&mut self, base: usize) {
        let mut kept = base;
        for at in base..self.ways.len() {
            if let Way::Slot(..) = self.ways[at] {
                self.ways[kept] = self.ways[at];
                kept += 1;
            }
        }
        self.ways.truncate(kept);
    }

    fn undo(&mut self, base: usize) {
        while self.ways.len() > base {
            if let Some(Way::Slot(slot, old)) = self.ways.pop() {
                self.slots[slot as usize] = old;
            }
        }
    }

    /// Runs from one step until the end, and says where in the text that is. `target` is where a look
    /// behind has to end.
    fn run(
        &mut self,
        job: &Job<'_>,
        pc: usize,
        at: usize,
        target: usize,
        deep: u32,
    ) -> Result<Option<usize>, Tired> {
        if deep > DEEPEST {
            return Err(Tired);
        }
        let (pattern, text) = (job.pattern, job.text);
        let base = self.ways.len();
        let (mut pc, mut at, mut call) = (pc, at, NOWHERE);
        loop {
            if self.steps == 0 {
                return Err(Tired);
            }
            self.steps -= 1;
            // Goes on with the next step unless told otherwise.
            let mut goes_on = true;
            let here = pc;
            pc += 1;
            match pattern.ops[here] {
                Op::Char(wanted) => match letter_at(text, at) {
                    Some(letter) if letter == wanted => at += letter.len_utf8(),
                    _ => goes_on = false,
                },
                Op::One(one) => match letter_at(text, at) {
                    Some(letter) if fits(&pattern.ones[one as usize], letter) => {
                        at += letter.len_utf8();
                    }
                    _ => goes_on = false,
                },
                Op::Text(from, to) => {
                    let wanted = &pattern.text.as_bytes()[from as usize..to as usize];
                    goes_on = text.as_bytes()[at..].starts_with(wanted);
                    at += if goes_on { wanted.len() } else { 0 };
                }
                Op::Run(run) => {
                    let run = &pattern.runs[run as usize];
                    let wanted = if run.how == How::Lazy {
                        run.least
                    } else {
                        run.most
                    };
                    let (taken, end) = count(&run.one, text, at, wanted);
                    goes_on = taken >= run.least;
                    if goes_on {
                        let next = pc as u32;
                        match run.how {
                            How::Greedy if taken > run.least => {
                                let least = count(&run.one, text, at, run.least).1;
                                self.ways.push(Way::Less {
                                    from: least as u32,
                                    to: end as u32,
                                    pc: next,
                                    call,
                                });
                            }
                            How::Lazy if run.most > run.least => self.ways.push(Way::More {
                                at: end as u32,
                                left: run.most - run.least,
                                pc: here as u32,
                                call,
                            }),
                            _ => {}
                        }
                        at = end;
                    }
                }
                Op::Try(other) => self.ways.push(Way::Step {
                    at: at as u32,
                    pc: other,
                    call,
                }),
                Op::Skip(other) => {
                    self.ways.push(Way::Step {
                        at: at as u32,
                        pc: pc as u32,
                        call,
                    });
                    pc = other as usize;
                }
                Op::Jump(to) => pc = to as usize,
                Op::Peek(bytes, other) => {
                    let next = text.as_bytes().get(at);
                    if !next.is_some_and(|it| has_byte(&pattern.peeks[bytes as usize], *it)) {
                        pc = other as usize;
                    }
                }
                Op::Save(slot) => self.set(slot, at as u32),
                Op::Begin(slot) => self.set(slot, at as u32),
                Op::Moved(slot, out) => {
                    if self.slots[slot as usize] == at as u32 {
                        pc = out as usize;
                    }
                }
                Op::Reset(slot) => self.set(slot, 0),
                Op::Count(slot) => self.set(slot, self.slots[slot as usize].saturating_add(1)),
                Op::Again {
                    slot,
                    least,
                    most,
                    lazy,
                    out,
                } => {
                    let done = self.slots[slot as usize];
                    if done >= most {
                        pc = out as usize;
                    } else if done >= least {
                        let other = if lazy { pc as u32 } else { out };
                        self.ways.push(Way::Step {
                            at: at as u32,
                            pc: other,
                            call,
                        });
                        if lazy {
                            pc = out as usize;
                        }
                    }
                }
                Op::At(spot) => goes_on = is_at(spot, text, at, job.search),
                Op::Before(one, not) => {
                    let before = letter_before(text, at);
                    goes_on = before.is_some_and(|it| fits(&pattern.ones[one as usize], it)) != not;
                }
                Op::Ahead { not, after } => {
                    let own = self.ways.len();
                    let found = self.run(job, pc, at, target, deep + 1)?.is_some();
                    if found && not {
                        self.undo(own);
                    } else if found {
                        self.decide(own);
                    }
                    goes_on = found != not;
                    pc = after as usize;
                }
                Op::Behind {
                    not,
                    after,
                    least,
                    most,
                } => {
                    let own = self.ways.len();
                    let mut from = Some(at);
                    let back = |it: usize| (it > 0).then(|| start_before(text, it));
                    for _ in 0..least {
                        from = from.and_then(back);
                    }
                    let (mut found, mut tried) = (false, least);
                    while let Some(start) = from.filter(|_| !found && tried <= most) {
                        found = self.run(job, pc, start, at, deep + 1)?.is_some();
                        (from, tried) = (back(start), tried.saturating_add(1));
                    }
                    if found && not {
                        self.undo(own);
                    } else if found {
                        self.decide(own);
                    }
                    goes_on = found != not;
                    pc = after as usize;
                }
                Op::Atomic(after) => {
                    let own = self.ways.len();
                    match self.run(job, pc, at, target, deep + 1)? {
                        Some(end) => {
                            self.decide(own);
                            (at, pc) = (end, after as usize);
                        }
                        None => goes_on = false,
                    }
                }
                Op::Here if at == target => return Ok(Some(at)),
                Op::Here => goes_on = false,
                Op::Same(same) => {
                    let (groups, fold) = &pattern.sames[same as usize];
                    let taken = groups.iter().rev();
                    let taken = taken.filter(|it| **it as usize <= pattern.groups as usize);
                    let taken = taken.filter_map(|it| self.group(*it as usize)).next();
                    let end = taken.and_then(|it| {
                        let wanted = text.get(it)?;
                        let there = text.get(at..at + wanted.len())?;
                        let is_same = if *fold {
                            there.to_lowercase() == wanted.to_lowercase()
                        } else {
                            there == wanted
                        };
                        is_same.then_some(at + wanted.len())
                    });
                    goes_on = end.is_some();
                    at = end.unwrap_or(at);
                }
                Op::Has(group, other) => {
                    let has = group <= pattern.groups && self.group(group as usize).is_some();
                    if !has {
                        pc = other as usize;
                    }
                }
                Op::Call(place) => {
                    self.calls.push((pc as u32, call));
                    call = self.calls.len() as u32 - 1;
                    pc = place as usize;
                }
                Op::Return => {
                    let (back, before) = self.calls[call as usize];
                    (pc, call) = (back as usize, before);
                }
                Op::Keep => self.set(0, at as u32),
                Op::Done => return Ok(Some(at)),
            }
            if goes_on {
                continue;
            }
            // Back to the last place where there was another way.
            loop {
                if self.ways.len() <= base {
                    return Ok(None);
                }
                match self.ways.pop() {
                    Some(Way::Slot(slot, old)) => self.slots[slot as usize] = old,
                    Some(Way::Step {
                        at: place,
                        pc: next,
                        call: own,
                    }) => {
                        (at, pc, call) = (place as usize, next as usize, own);
                        break;
                    }
                    Some(Way::Less {
                        from,
                        to,
                        pc: next,
                        call: own,
                    }) => {
                        let to = start_before(text, to as usize) as u32;
                        if to > from {
                            self.ways.push(Way::Less {
                                from,
                                to,
                                pc: next,
                                call: own,
                            });
                        }
                        (at, pc, call) = (to as usize, next as usize, own);
                        break;
                    }
                    Some(Way::More {
                        at: place,
                        left,
                        pc: step,
                        call: own,
                    }) => {
                        let Op::Run(run) = pattern.ops[step as usize] else {
                            continue;
                        };
                        let one = &pattern.runs[run as usize].one;
                        let (taken, end) = count(one, text, place as usize, 1);
                        if taken == 0 {
                            continue;
                        }
                        if left > 1 {
                            self.ways.push(Way::More {
                                at: end as u32,
                                left: left - 1,
                                pc: step,
                                call: own,
                            });
                        }
                        (at, pc, call) = (end, step as usize + 1, own);
                        break;
                    }
                    None => return Ok(None),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a pattern finds first, and what its groups took of it.
    fn found(pattern: &str, text: &str) -> Option<Vec<String>> {
        let pattern = Pattern::new(pattern).unwrap_or_else(|error| panic!("{pattern}: {error}"));
        let mut machine = Machine {
            steps: 200_000,
            ..Machine::default()
        };
        let search = Search {
            from: 0,
            first_line: true,
            goes_on: true,
        };
        let all = 0..text.len() + 1;
        machine.find(&pattern, text, all, search).unwrap()?;
        let groups = (0..pattern.groups()).map(|it| machine.group(it));
        Some(
            groups
                .map(|it| it.map_or("-".into(), |it| text[it].to_owned()))
                .collect(),
        )
    }

    #[track_caller]
    fn finds(pattern: &str, text: &str, wanted: &[&str]) {
        assert_eq!(
            found(pattern, text).as_deref(),
            Some(
                wanted
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .as_slice()
            ),
            "{pattern} in {text}"
        );
    }

    #[track_caller]
    fn misses(pattern: &str, text: &str) {
        assert_eq!(found(pattern, text), None, "{pattern} in {text}");
    }

    #[test]
    fn repeats_and_chooses() {
        finds("a+b", "xaaab", &["aaab"]);
        finds("a+?", "aaa", &["a"]);
        finds("<(.+?)>", "a <b> <c>", &["<b>", "b"]);
        finds("<(.+)>", "a <b> <c>", &["<b> <c>", "b> <c"]);
        finds("(ab|a)(bc)?", "abc", &["ab", "ab", "-"]);
        finds("(?:ab|a)(?:bc)d", "abcd", &["abcd"]);
        misses("a++ab", "aaab");
        misses("(?>a+)ab", "aaab");
        finds("(?:ab){2,3}", "abababab", &["ababab"]);
        finds("(?:ab){2}?", "ababab", &["abab"]);
        finds("(?:ab){2,3}?", "ababab", &["abab"]);
        finds("x{,2}y", "xxxy", &["xxy"]);
        finds("a{b", "a{b", &["a{b"]);
        finds(
            "(?:a|b|ab){60}c",
            &("ab".repeat(30) + "c"),
            &[&("ab".repeat(30) + "c")],
        );
        finds("(?:a*)*b", "aab", &["aab"]);
        finds("(a|b)*c", "abc", &["abc", "b"]);
        finds("(?:(a)|b)*", "ab", &["ab", "a"]);
        finds("你+好", "x你你好", &["你你好"]);
        finds("[^\"]*é", "é aé b", &["é aé"]);
    }

    #[test]
    fn looks_around() {
        finds("(?<=a)b", "bab", &["b"]);
        finds("(?<!a)b", "abb", &["b"]);
        finds("(?<=ab|x)c", "ac abc", &["c"]);
        finds("(?<=a+)c", "bc aac", &["c"]);
        finds(r"\bfoo\b(?!\()", "foo( foo", &["foo"]);
        finds(r"(?=(\w+))\1:", "abc:", &["abc:", "abc"]);
        misses("(?<=[^b])c", "bc");
        finds("^b$", "b\n", &["b"]);
        misses("^b", "ab");
        finds(r"a\z", "ba", &["a"]);
        misses(r"a\z", "ba\n");
        finds(r"a\Z", "ba\n", &["a"]);
        finds(r"(?<=é)x", "éx", &["x"]);
        finds(r"\Ga", "ab", &["a"]);
        misses(r"\Ga", "ba");
    }

    #[test]
    fn knows_letters() {
        finds(r"[\w&&[^\d]]+", "12ab3", &["ab"]);
        finds("[[:alpha:]_]+", "1a_é中2", &["a_é中"]);
        finds(r"[^\s\]]+", " a]", &["a"]);
        finds("[]a]+", "b]a", &["]a"]);
        finds(r"[a\-z]+", "b-a", &["-a"]);
        finds(r"\p{Lu}\p{Ll}+", "aBc", &["Bc"]);
        finds(r"\P{L}", "a1", &["1"]);
        finds(r"[\p{^Lu}]", "Ab", &["b"]);
        finds(r"\h+", "xyzaf0", &["af0"]);
        finds(r"\x41\x{42}\u0043", "ABC", &["ABC"]);
        finds("(?i)straSSe", "STRASSE", &["STRASSE"]);
        finds("a(?i:b)c", "aBc", &["aBc"]);
        misses("a(?i:b)c", "aBC");
        finds("a(?i)b|c", "aC", &["aC"]);
        finds("(?i)[^a]", "Ab", &["b"]);
        finds("(?x) a b # then\n c", "abc", &["abc"]);
        finds("(?m:a.b)", "a\nb", &["a\nb"]);
        misses("a.b", "a\nb");
    }

    #[test]
    fn refers_to_groups() {
        finds(r"(['\x22])(.*?)\1", "a 'b\" c'", &["'b\" c'", "'", "b\" c"]);
        finds(r"(?<q>a|b)\k<q>", "abb", &["bb", "b"]);
        finds(r"(?<p>\((?:[^()]|\g<p>)*\))", "x(a(b)c", &["(b)", "(b)"]);
        finds(
            r"(?x) \g<w> = (?<w> \w+ ) # (?<no>",
            "ab=cd",
            &["ab=cd", "cd"],
        );
        finds(r"(a)?(?(1)b|c)", "ab", &["ab", "a"]);
        finds(r"(a)?(?(1)b|c)", "xc", &["c", "-"]);
        finds(r"(a)(b)?\2c|a", "ac", &["a", "-", "-"]);
    }

    #[test]
    fn gives_up_in_time() {
        let pattern = Pattern::new("(?:a|a)*b").unwrap();
        let mut machine = Machine {
            steps: 100_000,
            ..Machine::default()
        };
        let text = "a".repeat(200);
        let search = Search {
            from: 0,
            first_line: true,
            goes_on: true,
        };
        assert_eq!(machine.find(&pattern, &text, 0..1, search), Err(Tired));
        for wrong in [
            "(",
            "a)",
            "*",
            "[",
            r"\p{Nope}",
            "(?<=a",
            "a{9999999}",
            "(?z)",
        ] {
            assert!(Pattern::new(wrong).is_err(), "{wrong}");
        }
        assert!(Pattern::new(&"(".repeat(5000)).is_err());
    }
}
