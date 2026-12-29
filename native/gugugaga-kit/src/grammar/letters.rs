//! Sets of letters, and the kinds Unicode sorts them into.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// Ranges of letters in order, shared by all patterns that name the same kind.
type Table = Arc<[(char, char)]>;

#[derive(Clone, Debug, PartialEq)]
pub enum Class {
    Word,
    Digit,
    Space,
    Hex,
    Table(Table),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Range(char, char),
    Class(Class),
    Not(Class),
    Set(Arc<Set>),
}

/// A letter fits if it is one of these.
pub type Union = Vec<Item>;

/// Letters that are in each of some unions, or in none of them.
#[derive(Clone, Debug, PartialEq)]
pub struct Set {
    /// The answer for plain letters, a bit each.
    plain: u128,
    all: Vec<Union>,
    not: bool,
    fold: bool,
}

/// The letters of a kind, as Unicode names it.
fn table(name: &str) -> Option<Table> {
    static KNOWN: OnceLock<Mutex<HashMap<String, Option<Table>>>> = OnceLock::new();
    let known = KNOWN.get_or_init(Mutex::default).lock();
    let mut known = known.unwrap_or_else(PoisonError::into_inner);
    if let Some(table) = known.get(name) {
        return table.clone();
    }
    let read = || {
        use regex_syntax::hir;
        let simple = |it: char| it.is_ascii_alphanumeric() || matches!(it, '_' | ' ' | '-' | '=');
        if name.is_empty() || !name.chars().all(simple) {
            return None;
        }
        let read = regex_syntax::parse(&format!("[\\p{{{name}}}]")).ok()?;
        Some(match read.kind() {
            hir::HirKind::Class(hir::Class::Unicode(class)) => {
                let ranges = class.ranges().iter();
                ranges.map(|it| (it.start(), it.end())).collect()
            }
            hir::HirKind::Literal(only) => {
                let only = std::str::from_utf8(&only.0).ok()?.chars();
                only.map(|it| (it, it)).collect()
            }
            _ => return None,
        })
    };
    let table = read();
    known.insert(name.to_owned(), table.clone());
    table
}

fn is_in(table: &[(char, char)], letter: char) -> bool {
    let at = table.partition_point(|it| it.1 < letter);
    table.get(at).is_some_and(|it| it.0 <= letter)
}

/// The kinds a word consists of, beyond plain letters.
fn words() -> &'static Table {
    static TABLE: OnceLock<Table> = OnceLock::new();
    TABLE.get_or_init(|| merged(&["L", "M", "Nd", "Pc"]))
}

fn merged(names: &[&str]) -> Table {
    let mut all: Vec<(char, char)> = Vec::new();
    for table in names.iter().filter_map(|it| table(it)) {
        all.extend(table.iter());
    }
    all.sort_unstable();
    all.into()
}

pub fn is_word(letter: char) -> bool {
    if letter.is_ascii() {
        letter.is_ascii_alphanumeric() || letter == '_'
    } else {
        is_in(words(), letter)
    }
}

impl Class {
    /// By the names between `[:` and `:]`.
    pub fn posix(name: &str) -> Option<Self> {
        let ranges = |all: &[(char, char)]| Some(Self::Table(all.into()));
        match name {
            "word" => Some(Self::Word),
            "digit" => Some(Self::Digit),
            "space" => Some(Self::Space),
            "xdigit" => Some(Self::Hex),
            "alpha" => Some(Self::Table(table("Alphabetic")?)),
            "alnum" => Some(Self::Table(merged(&["Alphabetic", "Nd"]))),
            "lower" => Some(Self::Table(table("Lowercase")?)),
            "upper" => Some(Self::Table(table("Uppercase")?)),
            "cntrl" => Some(Self::Table(merged(&["Cc", "Cf", "Cn", "Co"]))),
            "punct" => Some(Self::Table(merged(&["P", "S"]))),
            "graph" => Some(Self::Table(merged(&["L", "M", "N", "P", "S", "Cf", "Co"]))),
            "print" => Some(Self::Table(merged(&[
                "L", "M", "N", "P", "S", "Cf", "Co", "Zs",
            ]))),
            "ascii" => ranges(&[('\0', '\x7f')]),
            "blank" => Some(Self::Table(merged(&["Zs"])).with_tab()),
            _ => None,
        }
    }

    fn with_tab(self) -> Self {
        match self {
            Self::Table(all) => {
                let tab = [('\t', '\t')];
                Self::Table(tab.iter().chain(all.iter()).copied().collect())
            }
            other => other,
        }
    }

    /// By the names between `\p{` and `}`.
    pub fn named(name: &str) -> Option<Self> {
        let own = Self::posix(&name.to_lowercase());
        own.or_else(|| Some(Self::Table(table(name)?)))
    }

    fn has(&self, letter: char) -> bool {
        match self {
            Self::Word => is_word(letter),
            Self::Digit if letter.is_ascii() => letter.is_ascii_digit(),
            Self::Digit => table("Nd").is_some_and(|it| is_in(&it, letter)),
            Self::Space => letter.is_whitespace(),
            Self::Hex => letter.is_ascii_hexdigit(),
            Self::Table(table) => is_in(table, letter),
        }
    }
}

/// The same letter written large or small, and itself.
pub fn folded(letter: char) -> [char; 3] {
    if letter.is_ascii() {
        return [
            letter,
            letter.to_ascii_lowercase(),
            letter.to_ascii_uppercase(),
        ];
    }
    let single = |mut all: Vec<char>| all.pop().filter(|_| all.is_empty()).unwrap_or(letter);
    [
        letter,
        single(letter.to_lowercase().collect()),
        single(letter.to_uppercase().collect()),
    ]
}

impl Set {
    pub fn new(all: Vec<Union>, not: bool, fold: bool) -> Self {
        let mut set = Self {
            plain: 0,
            all,
            not,
            fold,
        };
        for code in 0..128u8 {
            if set.find(char::from(code)) {
                set.plain |= 1 << code;
            }
        }
        set
    }

    fn find(&self, letter: char) -> bool {
        let one_of = |letter: char| {
            self.all.iter().all(|union| {
                union.iter().any(|it| match it {
                    Item::Range(from, to) => (*from..=*to).contains(&letter),
                    Item::Class(class) => class.has(letter),
                    Item::Not(class) => !class.has(letter),
                    Item::Set(set) => set.has(letter),
                })
            })
        };
        let found = if self.fold {
            folded(letter).into_iter().any(one_of)
        } else {
            one_of(letter)
        };
        found != self.not
    }

    pub fn has(&self, letter: char) -> bool {
        if letter.is_ascii() {
            self.plain >> u32::from(letter) & 1 == 1
        } else {
            self.find(letter)
        }
    }

    pub fn plain(&self) -> u128 {
        self.plain
    }

    /// Whether letters beyond the plain ones can be in it.
    pub fn is_wide(&self) -> bool {
        let is_plain = |it: &Item| match it {
            Item::Range(_, to) => to.is_ascii() && !self.fold,
            Item::Class(Class::Hex) => true,
            Item::Set(set) => !set.is_wide(),
            _ => false,
        };
        self.not || !self.all.iter().any(|it| it.iter().all(is_plain))
    }
}
