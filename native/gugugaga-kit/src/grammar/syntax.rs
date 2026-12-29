//! Reads patterns the way grammars write them, which is the syntax of Oniguruma.

use std::sync::Arc;

use super::letters::{Class, Item, Set, Union};

/// So deep may groups be within each other.
const DEEPEST: usize = 100;
/// So often may something be repeated, unless there is no limit.
const MOST: u32 = 100_000;
pub const ENDLESS: u32 = u32::MAX;

/// Exactly one letter.
#[derive(Clone, Debug, PartialEq)]
pub enum One {
    Char(char),
    /// Large or small.
    Fold(char),
    /// Any but the end of a line.
    Any,
    Whole,
    Set(Arc<Set>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    Greedy,
    Lazy,
    /// Never gives back what it took.
    Possessive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spot {
    LineStart,
    LineEnd,
    TextStart,
    TextEnd,
    /// The end, or right before the last line break.
    LastLine,
    /// Where the search began.
    SearchStart,
    Border,
    NoBorder,
}

#[derive(Clone, Debug)]
pub enum Node {
    Nothing,
    One(One),
    /// One after the other.
    All(Vec<Node>),
    /// The first of these that fits.
    Either(Vec<Node>),
    Repeat(Box<Node>, u32, u32, How),
    Group(u32, Box<Node>),
    Ahead(bool, Box<Node>),
    Behind(bool, Box<Node>),
    Atomic(Box<Node>),
    /// The same as what one of these groups took.
    Again(Vec<u32>, bool),
    Call(u32),
    /// The first if a group took something, else the second.
    If(u32, Box<Node>, Box<Node>),
    At(Spot),
    Keep,
}

#[derive(Clone, Copy, Default)]
struct Flags {
    fold: bool,
    spaced: bool,
    whole: bool,
}

struct Parser<'a> {
    text: &'a [char],
    at: usize,
    flags: Flags,
    /// How many groups there are up to here.
    groups: u32,
    /// The names groups have, up to here.
    named: Vec<(String, u32)>,
    /// How many groups there are in all, and their names, once the pattern was read.
    known: Option<&'a (u32, Vec<(String, u32)>)>,
    /// That would have been needed.
    asked: bool,
    deep: usize,
}

type Read<T> = Result<T, &'static str>;

/// Takes a pattern apart. Says how many groups it has, too.
pub fn parse(text: &str) -> Read<(Node, u32)> {
    let text: Vec<char> = text.chars().collect();
    let read = |known| {
        let mut parser = Parser {
            text: &text,
            at: 0,
            flags: Flags::default(),
            groups: 0,
            named: Vec::new(),
            known,
            asked: false,
            deep: 0,
        };
        let node = parser.either()?;
        if parser.at < parser.text.len() {
            return Err("a parenthesis too many");
        }
        Ok((node, parser.groups, parser.named, parser.asked))
    };
    let (node, groups, named, asked) = read(None)?;
    if !asked {
        return Ok((node, groups));
    }
    // What a name stands for can come after it.
    let (node, groups, ..) = read(Some(&(groups, named)))?;
    Ok((node, groups))
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.text.get(self.at).copied()
    }

    fn after(&self, by: usize) -> Option<char> {
        self.text.get(self.at + by).copied()
    }

    fn take(&mut self, wanted: char) -> bool {
        let is = self.peek() == Some(wanted);
        self.at += usize::from(is);
        is
    }

    fn next(&mut self) -> Read<char> {
        let next = self.peek().ok_or("it ends too early")?;
        self.at += 1;
        Ok(next)
    }

    /// Everything up to a sign, which is taken too.
    fn until(&mut self, close: char) -> Read<String> {
        let rest = &self.text[self.at..];
        let length = rest.iter().position(|it| *it == close);
        let length = length.ok_or("a sign is missing")?;
        self.at += length + 1;
        Ok(rest[..length].iter().collect())
    }

    fn either(&mut self) -> Read<Node> {
        self.deep += 1;
        if self.deep > DEEPEST {
            return Err("too deep");
        }
        let mut all = vec![self.sequence()?];
        while self.take('|') {
            all.push(self.sequence()?);
        }
        self.deep -= 1;
        Ok(match all.pop() {
            Some(only) if all.is_empty() => only,
            last => {
                all.extend(last);
                Node::Either(all)
            }
        })
    }

    /// Leaves out gaps and remarks, where these do not count.
    fn skip(&mut self) {
        while self.flags.spaced {
            match self.peek() {
                Some(it) if it.is_whitespace() => self.at += 1,
                Some('#') => {
                    while self.peek().is_some_and(|it| it != '\n') {
                        self.at += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn sequence(&mut self) -> Read<Node> {
        let mut all = Vec::new();
        loop {
            self.skip();
            let Some(next) = self.peek().filter(|it| !matches!(it, '|' | ')')) else {
                break;
            };
            if next == '(' {
                if let Some(rest) = self.change_flags()? {
                    all.extend(rest);
                    break;
                }
            }
            let Some(node) = self.atom()? else { continue };
            all.push(self.repeated(node)?);
        }
        Ok(match all.pop() {
            None => Node::Nothing,
            Some(only) if all.is_empty() => only,
            last => {
                all.extend(last);
                Node::All(all)
            }
        })
    }

    /// `(?i)` counts for all that follows in its group, over every `|` in it.
    fn change_flags(&mut self) -> Read<Option<Option<Node>>> {
        let before = (self.at, self.flags);
        if self.after(1) != Some('?') {
            return Ok(None);
        }
        self.at += 2;
        if self.read_flags() && self.take(')') {
            let rest = self.either()?;
            self.flags = before.1;
            return Ok(Some(Some(rest)));
        }
        (self.at, self.flags) = before;
        Ok(None)
    }

    /// Whether nothing but known flags comes here.
    fn read_flags(&mut self) -> bool {
        let mut on = true;
        while let Some(letter) = self.peek() {
            match letter {
                '-' => on = false,
                'i' => self.flags.fold = on,
                'x' => self.flags.spaced = on,
                'm' => self.flags.whole = on,
                // What counts as a word or a digit stays the same.
                'W' | 'D' | 'S' | 'P' | 'a' | 'u' | 'y' => {}
                ')' | ':' => return true,
                _ => return false,
            }
            self.at += 1;
        }
        false
    }

    fn repeated(&mut self, mut node: Node) -> Read<Node> {
        loop {
            self.skip();
            let (least, most, is_range) = match self.peek() {
                Some('*') => (0, ENDLESS, false),
                Some('+') => (1, ENDLESS, false),
                Some('?') => (0, 1, false),
                Some('{') => match self.range() {
                    Some((least, most)) => (least, most, true),
                    None => return Ok(node),
                },
                _ => return Ok(node),
            };
            self.at += usize::from(!is_range);
            // `{n}?` is what may be missing, and `{n,m}+` one or more of that.
            let exact = is_range && least == most;
            let how = if !exact && self.take('?') {
                How::Lazy
            } else if !is_range && self.take('+') {
                How::Possessive
            } else {
                How::Greedy
            };
            if least > MOST || (most != ENDLESS && (most > MOST || most < least)) {
                return Err("repeated too often");
            }
            node = Node::Repeat(Box::new(node), least, most, how);
        }
    }

    /// `{2}`, `{2,}`, `{,2}` or `{1,2}`. Anything else is just a brace.
    fn range(&mut self) -> Option<(u32, u32)> {
        let close = self.text[self.at..].iter().position(|it| *it == '}')?;
        let inside: String = self.text[self.at + 1..self.at + close].iter().collect();
        let number = |it: &str| it.parse::<u32>().ok().filter(|_| !it.starts_with('+'));
        let found = match inside.split_once(',') {
            Some(("", "")) => None,
            Some(("", most)) => Some((0, number(most)?)),
            Some((least, "")) => Some((number(least)?, ENDLESS)),
            Some((least, most)) => Some((number(least)?, number(most)?)),
            None => number(&inside).map(|it| (it, it)),
        };
        self.at += found.map_or(0, |_| close + 1);
        found
    }

    fn letter(&self, letter: char) -> Node {
        let folds = self.flags.fold && letter.is_alphabetic();
        Node::One(if folds {
            One::Fold(letter)
        } else {
            One::Char(letter)
        })
    }

    fn set(&self, class: Class, not: bool) -> Node {
        let union = vec![Item::Class(class)];
        Node::One(One::Set(Arc::new(Set::new(vec![union], not, false))))
    }

    fn atom(&mut self) -> Read<Option<Node>> {
        Ok(Some(match self.next()? {
            '(' => return self.group(),
            '[' => {
                let (all, not) = self.inside_set()?;
                Node::One(One::Set(Arc::new(Set::new(all, not, self.flags.fold))))
            }
            '.' if self.flags.whole => Node::One(One::Whole),
            '.' => Node::One(One::Any),
            '^' => Node::At(Spot::LineStart),
            '$' => Node::At(Spot::LineEnd),
            '\\' => self.escape()?,
            '*' | '+' | '?' => return Err("nothing to repeat"),
            letter => self.letter(letter),
        }))
    }

    fn close(&mut self) -> Read<()> {
        self.take(')').then_some(()).ok_or("a parenthesis is open")
    }

    fn group(&mut self) -> Read<Option<Node>> {
        let before = self.flags;
        if !self.take('?') {
            self.groups += 1;
            let own = self.groups;
            let inner = Box::new(self.either()?);
            self.flags = before;
            self.close()?;
            return Ok(Some(Node::Group(own, inner)));
        }
        let sign = self.next()?;
        let look = |not: bool, behind: bool, inner: Node| {
            let inner = Box::new(inner);
            if behind {
                Node::Behind(not, inner)
            } else {
                Node::Ahead(not, inner)
            }
        };
        let node = match sign {
            ':' => self.either()?,
            '=' | '!' => look(sign == '!', false, self.either()?),
            '>' => Node::Atomic(Box::new(self.either()?)),
            '#' => {
                self.until(')')?;
                return Ok(None);
            }
            '<' if matches!(self.peek(), Some('=' | '!')) => {
                let not = self.next()? == '!';
                look(not, true, self.either()?)
            }
            '<' | '\'' | 'P' => {
                if sign == 'P' && !self.take('<') {
                    return Err("an unknown group");
                }
                let name = self.until(if sign == '\'' { '\'' } else { '>' })?;
                self.groups += 1;
                let own = self.groups;
                self.named.push((name, own));
                Node::Group(own, Box::new(self.either()?))
            }
            '(' => {
                let name = self.until(')')?;
                let name = name.trim_matches(['<', '>', '\'']);
                let own = self.numbers_of(name)?[0];
                let (yes, no) = match self.either()? {
                    Node::Either(mut all) if all.len() == 2 => {
                        let no = all.pop().unwrap_or(Node::Nothing);
                        (all.pop().unwrap_or(Node::Nothing), no)
                    }
                    only => (only, Node::Nothing),
                };
                Node::If(own, Box::new(yes), Box::new(no))
            }
            _ => {
                self.at -= 1;
                if !self.read_flags() || !self.take(':') {
                    return Err("an unknown group");
                }
                self.either()?
            }
        };
        self.flags = before;
        self.close()?;
        Ok(Some(node))
    }

    /// The groups of a name or a number, which may count back from here.
    fn numbers_of(&mut self, name: &str) -> Read<Vec<u32>> {
        let Some((all, names)) = self.known else {
            self.asked = true;
            return Ok(vec![0]);
        };
        let own = if let Some(back) = name.strip_prefix('-') {
            let back = back.parse::<u32>().ok();
            let own = back.and_then(|it| (self.groups + 1).checked_sub(it));
            own.filter(|it| *it > 0).into_iter().collect()
        } else if let Ok(own) = name.parse::<u32>() {
            Vec::from_iter((own <= *all).then_some(own))
        } else {
            let of_name = names.iter().filter(|it| it.0 == name);
            of_name.map(|it| it.1).collect::<Vec<_>>()
        };
        if own.is_empty() {
            return Err("an unknown group");
        }
        Ok(own)
    }

    fn hex(&mut self, most: usize) -> u32 {
        let mut value = 0;
        for _ in 0..most {
            let Some(digit) = self.peek().and_then(|it| it.to_digit(16)) else {
                break;
            };
            value = value * 16 + digit;
            self.at += 1;
        }
        value
    }

    fn octal(&mut self, most: usize) -> u32 {
        let mut value = 0;
        for _ in 0..most {
            let Some(digit) = self.peek().and_then(|it| it.to_digit(8)) else {
                break;
            };
            value = value * 8 + digit;
            self.at += 1;
        }
        value
    }

    /// What a letter after a backslash stands for, if that is another letter.
    fn sign(&mut self, letter: char) -> Read<Option<char>> {
        let code = match letter {
            't' => 0x09,
            'n' => 0x0a,
            'v' => 0x0b,
            'f' => 0x0c,
            'r' => 0x0d,
            'a' => 0x07,
            'e' => 0x1b,
            'x' if self.take('{') => {
                let code = self.hex(8);
                self.take('}').then_some(code).ok_or("a brace is open")?
            }
            'x' => self.hex(2),
            'u' => self.hex(4),
            '0' => self.octal(2),
            'c' => u32::from(self.next()?) & 0x1f,
            _ => return Ok(None),
        };
        // Beyond the last letter there is none.
        Ok(Some(char::from_u32(code).unwrap_or(char::MAX)))
    }

    /// Letters of a kind, and whether all others are meant.
    fn class(&mut self, letter: char) -> Read<Option<(Class, bool)>> {
        Ok(Some(match letter {
            'w' => (Class::Word, false),
            'W' => (Class::Word, true),
            'd' => (Class::Digit, false),
            'D' => (Class::Digit, true),
            's' => (Class::Space, false),
            'S' => (Class::Space, true),
            'h' => (Class::Hex, false),
            'H' => (Class::Hex, true),
            'p' | 'P' if self.take('{') => {
                let name = self.until('}')?;
                let (not, name) = match name.strip_prefix('^') {
                    Some(rest) => (true, rest.to_owned()),
                    None => (false, name),
                };
                let class = Class::named(&name).ok_or("an unknown kind of letters")?;
                (class, not != (letter == 'P'))
            }
            _ => return Ok(None),
        }))
    }

    fn escape(&mut self) -> Read<Node> {
        let letter = self.next()?;
        if let Some((class, not)) = self.class(letter)? {
            return Ok(self.set(class, not));
        }
        Ok(match letter {
            'A' => Node::At(Spot::TextStart),
            'z' => Node::At(Spot::TextEnd),
            'Z' => Node::At(Spot::LastLine),
            'G' => Node::At(Spot::SearchStart),
            'b' | 'y' => Node::At(Spot::Border),
            'B' | 'Y' => Node::At(Spot::NoBorder),
            'K' => Node::Keep,
            'N' => Node::One(One::Any),
            'O' | 'X' => Node::One(One::Whole),
            'R' => {
                let both = vec![self.letter('\r'), self.letter('\n')];
                let one = [
                    '\n', '\u{b}', '\u{c}', '\r', '\u{85}', '\u{2028}', '\u{2029}',
                ];
                let one = one.into_iter().map(|it| Item::Range(it, it)).collect();
                let one = Set::new(vec![one], false, false);
                let one = Node::One(One::Set(Arc::new(one)));
                Node::Atomic(Box::new(Node::Either(vec![Node::All(both), one])))
            }
            '1'..='9' => {
                self.at -= 1;
                let rest = self.text[self.at..].iter();
                let digits: String = rest.take_while(|it| it.is_ascii_digit()).collect();
                let number = digits.parse::<u32>().unwrap_or(u32::MAX);
                if number <= 9 || self.numbers_of(&digits).is_ok() {
                    self.at += digits.len();
                    return Ok(Node::Again(vec![number], self.flags.fold));
                }
                if letter < '8' {
                    let code = self.octal(3);
                    return Ok(self.letter(char::from_u32(code).unwrap_or(char::MAX)));
                }
                self.at += 1;
                self.letter(letter)
            }
            'k' | 'g' if matches!(self.peek(), Some('<' | '\'')) => {
                let close = if self.next()? == '<' { '>' } else { '\'' };
                let name = self.until(close)?;
                let own = self.numbers_of(&name)?;
                if letter == 'g' {
                    Node::Call(own[0])
                } else {
                    Node::Again(own, self.flags.fold)
                }
            }
            _ => match self.sign(letter)? {
                Some(sign) => self.letter(sign),
                None => self.letter(letter),
            },
        })
    }

    /// What stands between brackets: letters that have to be in each of these, or in none.
    fn inside_set(&mut self) -> Read<(Vec<Union>, bool)> {
        self.deep += 1;
        if self.deep > DEEPEST {
            return Err("too deep");
        }
        let not = self.take('^');
        let mut all = vec![Union::new()];
        let mut first = true;
        loop {
            let letter = self.next()?;
            let starts = std::mem::take(&mut first);
            let own = all.last_mut().ok_or("no letters")?;
            let from = match letter {
                ']' if starts && self.text[self.at..].contains(&']') => ']',
                ']' => break,
                '&' if self.peek() == Some('&') => {
                    self.at += 1;
                    all.push(Union::new());
                    continue;
                }
                '[' => {
                    if let Some(class) = self.posix()? {
                        own.push(class);
                    } else {
                        let (inner, not) = self.inside_set()?;
                        own.push(Item::Set(Arc::new(Set::new(inner, not, self.flags.fold))));
                    }
                    continue;
                }
                '\\' => {
                    let letter = self.next()?;
                    if let Some((class, not)) = self.class(letter)? {
                        own.push(if not {
                            Item::Not(class)
                        } else {
                            Item::Class(class)
                        });
                        continue;
                    }
                    self.sign_in_set(letter)?
                }
                other => other,
            };
            let to = self.end_of_range()?.unwrap_or(from);
            if to < from {
                return Err("a range that goes back");
            }
            let own = all.last_mut().ok_or("no letters")?;
            own.push(Item::Range(from, to));
        }
        self.deep -= 1;
        Ok((all, not))
    }

    fn sign_in_set(&mut self, letter: char) -> Read<char> {
        if letter == 'b' {
            return Ok('\u{8}');
        }
        if ('1'..='7').contains(&letter) {
            self.at -= 1;
            let code = self.octal(3);
            return Ok(char::from_u32(code).unwrap_or(char::MAX));
        }
        Ok(self.sign(letter)?.unwrap_or(letter))
    }

    /// The last letter of a range, if a dash here begins its second half.
    fn end_of_range(&mut self) -> Read<Option<char>> {
        let next = self.after(1);
        if self.peek() != Some('-') || matches!(next, None | Some(']' | '[')) {
            return Ok(None);
        }
        if next == Some('&') && self.after(2) == Some('&') {
            return Ok(None);
        }
        if next == Some('\\') {
            let is_class = matches!(
                self.after(2),
                Some('w' | 'W' | 'd' | 'D' | 's' | 'S' | 'h' | 'H' | 'p' | 'P')
            );
            if is_class {
                return Ok(None);
            }
        }
        self.at += 1;
        let letter = self.next()?;
        Ok(Some(if letter == '\\' {
            let letter = self.next()?;
            self.sign_in_set(letter)?
        } else {
            letter
        }))
    }

    /// `[:alpha:]` and the like, after its first bracket.
    fn posix(&mut self) -> Read<Option<Item>> {
        if self.peek() != Some(':') {
            return Ok(None);
        }
        let rest = &self.text[self.at + 1..];
        let end = rest.windows(2).position(|it| it == [':', ']']);
        let Some(end) = end.filter(|it| *it <= 12) else {
            return Ok(None);
        };
        let name: String = rest[..end].iter().collect();
        let (not, bare) = match name.strip_prefix('^') {
            Some(rest) => (true, rest),
            None => (false, name.as_str()),
        };
        let Some(class) = Class::posix(bare) else {
            return Ok(None);
        };
        self.at += end + 3;
        Ok(Some(if not {
            Item::Not(class)
        } else {
            Item::Class(class)
        }))
    }
}
