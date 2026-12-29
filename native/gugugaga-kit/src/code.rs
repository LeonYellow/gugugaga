//! Colours for code, line by line. It reads words, strings, numbers and comments, and nothing of the
//! grammar, which is enough to find one's way in any language and costs next to no memory. Languages
//! somebody else brings are read with their own grammars. A line only has to know in the middle of what
//! it begins, so after a change little is read again.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, OnceLock, PoisonError, RwLock};

use crate::element::{span, Span, Thickness};
use crate::grammar::{Grammar, Scope, State};
use crate::ink::{Ink, Shade};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Plain,
    Keyword,
    Type,
    Function,
    /// The name of a property, an attribute or a setting.
    Name,
    Text,
    Number,
    Comment,
    Heading,
    Added,
    Removed,
    /// A bracket, by how many others it is in.
    Bracket(u8),
    /// What a grammar calls it.
    Scope(Scope),
}

impl Kind {
    /// Whether a computer reads it, unlike a comment or a text in quotes.
    pub fn is_code(self) -> bool {
        match self {
            Self::Text | Self::Comment | Self::Heading => false,
            Self::Scope(scope) => {
                let quoted = |it: &std::sync::Arc<str>| {
                    it.starts_with("string") || it.starts_with("comment")
                };
                !scope.path().iter().any(quoted)
            }
            _ => true,
        }
    }
}

/// What a line begins in the middle of.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Within {
    #[default]
    Nothing,
    Comment,
    /// A text that ends with this, `true` when it takes three of them.
    Text(char, bool),
    /// A tag of HTML that goes on.
    Tag,
    /// Code within Markdown.
    Fence,
    /// Rules of a grammar that are still open.
    Rules(State),
    /// Reading took too long, and what follows stays plain.
    Lost,
}

/// How a language is read, beyond what [`Tongue`] says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Manner {
    #[default]
    Usual,
    Diff,
    Markdown,
    Tags,
    /// What stands before a colon or an equals sign is a name.
    Settings,
    Styles,
}

/// What a language is written with.
#[derive(Clone, Copy)]
struct Tongue {
    keywords: &'static str,
    /// Types that begin with a small letter.
    types: &'static str,
    comments: &'static [&'static str],
    block: Option<(&'static str, &'static str)>,
    quotes: &'static str,
    /// Three of a quote begin a text that goes on over lines.
    triple: bool,
    manner: Manner,
}

const C_LIKE: Tongue = Tongue {
    keywords: "",
    types: "",
    comments: &["//"],
    block: Some(("/*", "*/")),
    quotes: "\"'",
    triple: false,
    manner: Manner::Usual,
};
const HASHED: Tongue = Tongue {
    comments: &["#"],
    block: None,
    ..C_LIKE
};

/// The usual name of a language, whatever a file or a writer calls it.
pub fn name(language: &str) -> &'static str {
    match language.to_lowercase().as_str() {
        "rs" | "rust" => "Rust",
        "ts" | "typescript" | "mts" | "cts" => "TypeScript",
        "tsx" => "TSX",
        "js" | "javascript" | "mjs" | "cjs" | "node" => "JavaScript",
        "jsx" => "JSX",
        "py" | "python" | "python3" => "Python",
        "go" | "golang" => "Go",
        "java" => "Java",
        "kt" | "kts" | "kotlin" => "Kotlin",
        "swift" => "Swift",
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" | "c++" => "C++",
        "cs" | "csharp" | "c#" => "C#",
        "rb" | "ruby" => "Ruby",
        "php" => "PHP",
        "sh" | "bash" | "zsh" | "shell" | "console" | "shellscript" | "fish" => "Shell",
        "json" | "jsonc" | "json5" => "JSON",
        "yml" | "yaml" => "YAML",
        "toml" | "ini" | "conf" | "env" | "properties" => "TOML",
        "html" | "htm" | "xml" | "svg" | "vue" | "svelte" => "HTML",
        "css" | "scss" | "less" => "CSS",
        "sql" => "SQL",
        "diff" | "patch" => "Diff",
        "md" | "markdown" | "mdx" => "Markdown",
        "lua" => "Lua",
        "dart" => "Dart",
        "dockerfile" | "docker" => "Dockerfile",
        "makefile" | "make" | "mk" => "Makefile",
        "scala" | "sbt" => "Scala",
        "zig" => "Zig",
        "ex" | "exs" | "elixir" => "Elixir",
        "graphql" | "gql" => "GraphQL",
        "proto" | "protobuf" => "Protobuf",
        "tf" | "hcl" | "terraform" => "Terraform",
        "m" | "mm" | "objective-c" => "Objective-C",
        _ => "",
    }
}

fn tongue(name: &str) -> Option<Tongue> {
    Some(match name {
        "Rust" => Tongue {
            keywords: "as async await break const continue crate dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return self Self static struct super trait true type unsafe use where while",
            types: "bool char f32 f64 i8 i16 i32 i64 i128 isize str u8 u16 u32 u64 u128 usize",
            // An apostrophe is also what lifetimes begin with.
            quotes: "\"",
            ..C_LIKE
        },
        "TypeScript" | "TSX" | "JavaScript" | "JSX" => Tongue {
            keywords: "abstract as async await break case catch class const continue debugger default delete do else enum export extends false finally for from function get if implements import in instanceof interface keyof let new null of private protected public readonly return satisfies set static super switch this throw true try type typeof undefined var void while with yield",
            types: "any bigint boolean never number object string symbol unknown",
            quotes: "\"'`",
            ..C_LIKE
        },
        "Python" => Tongue {
            triple: true,
            keywords: "and as assert async await break class continue def del elif else except False finally for from global if import in is lambda match None nonlocal not or pass raise return self True try while with yield",
            types: "bool bytes dict float int list set str tuple",
            ..HASHED
        },
        "Go" => Tongue {
            keywords: "break case chan const continue default defer else fallthrough false for func go goto if import interface iota map nil package range return select struct switch true type var",
            types: "any bool byte error float32 float64 int int8 int16 int32 int64 rune string uint uint8 uint16 uint32 uint64 uintptr",
            quotes: "\"'`",
            ..C_LIKE
        },
        "Java" | "Kotlin" | "C#" | "Dart" | "Scala" => Tongue {
            keywords: "abstract as async await base break case catch class const continue data default do else enum extends false final finally for foreach fun get if implements import in interface internal is lateinit namespace new null object open operator out override package private protected public readonly return sealed set static struct super switch this throw throws true try typeof using val var virtual void when where while yield",
            types: "bool boolean byte char decimal double float int long short string",
            ..C_LIKE
        },
        "Swift" => Tongue {
            keywords: "as async await break case catch class continue default defer deinit do else enum extension false fileprivate final for func guard if import in init inout internal is lazy let nil open override private protocol public repeat rethrows return self Self static struct subscript super switch throw throws true try typealias var weak where while",
            ..C_LIKE
        },
        "C" | "C++" | "Objective-C" => Tongue {
            keywords: "auto break case catch class const constexpr continue default define delete do else endif enum explicit extern false for friend goto if ifdef ifndef include inline namespace new noexcept nullptr operator override private protected public return sizeof static static_cast struct switch template this throw true try typedef typename union using virtual volatile while",
            types: "bool char double float int long short signed size_t uint8_t uint16_t uint32_t uint64_t int32_t int64_t unsigned void",
            ..C_LIKE
        },
        "Ruby" => Tongue {
            keywords: "alias and begin break case class def defined do else elsif end ensure false for if in module next nil not or redo require rescue retry return self super then true undef unless until when while yield",
            ..HASHED
        },
        "PHP" => Tongue {
            keywords: "abstract as break case catch class const continue declare default do echo else elseif extends false final finally fn for foreach function global if implements include instanceof interface match namespace new null private protected public readonly require return static switch throw trait true try use var while yield",
            types: "array bool float int mixed string void",
            comments: &["//", "#"],
            ..C_LIKE
        },
        "Shell" | "Dockerfile" | "Makefile" => Tongue {
            keywords: "alias case cd do done echo elif else esac eval exec exit export fi for function if in local read return set shift source sudo then trap unset until while ADD ARG CMD COPY ENTRYPOINT ENV EXPOSE FROM RUN USER VOLUME WORKDIR",
            ..HASHED
        },
        "JSON" => Tongue {
            manner: Manner::Settings,
            keywords: "true false null",
            quotes: "\"",
            ..C_LIKE
        },
        "YAML" | "TOML" => Tongue {
            manner: Manner::Settings,
            keywords: "true false null yes no",
            ..HASHED
        },
        "CSS" => Tongue {
            keywords: "",
            comments: &[],
            manner: Manner::Styles,
            ..C_LIKE
        },
        "HTML" => Tongue {
            comments: &[],
            block: Some(("<!--", "-->")),
            manner: Manner::Tags,
            ..C_LIKE
        },
        "SQL" => Tongue {
            keywords: "add all alter and as asc between by case constraint create default delete desc distinct drop else end exists foreign from full group having if in index inner insert into is join key left like limit not null offset on or order outer primary references returning right select set table then union unique update using values view when where with ADD ALL ALTER AND AS ASC BETWEEN BY CASE CONSTRAINT CREATE DEFAULT DELETE DESC DISTINCT DROP ELSE END EXISTS FOREIGN FROM FULL GROUP HAVING IF IN INDEX INNER INSERT INTO IS JOIN KEY LEFT LIKE LIMIT NOT NULL OFFSET ON OR ORDER OUTER PRIMARY REFERENCES RETURNING RIGHT SELECT SET TABLE THEN UNION UNIQUE UPDATE USING VALUES VIEW WHEN WHERE WITH",
            types: "bigint boolean char date decimal float int integer numeric real serial text timestamp uuid varchar",
            comments: &["--"],
            ..C_LIKE
        },
        "Lua" => Tongue {
            keywords: "and break do else elseif end false for function goto if in local nil not or repeat return then true until while",
            comments: &["--"],
            block: None,
            ..C_LIKE
        },
        "Zig" => Tongue {
            keywords: "and anytype break catch comptime const continue defer else enum errdefer error export extern false fn for if inline null or orelse packed pub return struct switch test true try undefined union unreachable usingnamespace var while",
            types: "bool f32 f64 i8 i16 i32 i64 isize u8 u16 u32 u64 usize void",
            block: None,
            ..C_LIKE
        },
        "Elixir" => Tongue {
            keywords: "after alias and case catch cond def defimpl defmacro defmodule defp defprotocol defstruct do else end false fn for if import in nil not or quote raise receive require rescue super true try unless unquote use when with",
            triple: true,
            ..HASHED
        },
        "GraphQL" => Tongue {
            keywords: "directive enum extend false fragment implements input interface mutation null on query scalar schema subscription true type union",
            triple: true,
            ..HASHED
        },
        "Protobuf" => Tongue {
            keywords: "enum extend false import map message oneof option optional package repeated required reserved returns rpc service stream syntax true",
            types: "bool bytes double fixed32 fixed64 float int32 int64 sint32 sint64 string uint32 uint64",
            ..C_LIKE
        },
        "Terraform" => Tongue {
            keywords: "data false for if in locals module null output provider resource terraform true variable",
            comments: &["#", "//"],
            manner: Manner::Settings,
            ..C_LIKE
        },
        "Diff" => Tongue {
            manner: Manner::Diff,
            ..C_LIKE
        },
        "Markdown" => Tongue {
            manner: Manner::Markdown,
            ..C_LIKE
        },
        _ => return None,
    })
}

/// Reads one language.
#[derive(Clone)]
pub struct Reader(Way);

#[derive(Clone)]
enum Way {
    Plain,
    Own(&'static Known),
    Taught(Arc<Lesson>),
}

/// How to read a language somebody else brings.
pub struct Lesson {
    pub grammar: Grammar,
    /// What begins a comment that ends with its line.
    pub comment: Option<String>,
}

/// A language that can be learned, and the files that are in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub id: String,
    /// Another one means that the grammar has changed.
    pub revision: String,
    pub title: String,
    /// With their dots, as in `.html.j2`.
    pub endings: Vec<String>,
    pub names: Vec<String>,
}

enum Learned {
    Not,
    /// Somebody was asked for it.
    Asked,
    Done(Arc<Lesson>),
    /// There is nothing to learn from.
    Never,
}

type AskFn = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Default)]
struct School {
    offers: Vec<(Offer, Learned)>,
    ask: Option<AskFn>,
}

fn school() -> &'static RwLock<School> {
    static SCHOOL: OnceLock<RwLock<School>> = OnceLock::new();
    SCHOOL.get_or_init(RwLock::default)
}

/// Says which languages can be learned. `ask` is called with the id of one as soon as somebody needs it,
/// on any thread, and should [`teach`] it. True when anything is different now.
pub fn offer(all: Vec<Offer>, ask: impl Fn(&str) + Send + Sync + 'static) -> bool {
    let mut school = school().write().unwrap_or_else(PoisonError::into_inner);
    let same = school.offers.iter().map(|it| &it.0).eq(&all);
    let mut before = std::mem::take(&mut school.offers);
    let keep = |offer: Offer| {
        let known = before.iter().position(|it| it.0 == offer);
        let learned = known.map_or(Learned::Not, |at| before.swap_remove(at).1);
        (offer, learned)
    };
    school.offers = all.into_iter().map(keep).collect();
    school.ask = Some(Arc::new(ask));
    !same
}

/// Hands over what was asked for, or nothing when that is not to be had.
pub fn teach(id: &str, lesson: Option<Lesson>) {
    let mut school = school().write().unwrap_or_else(PoisonError::into_inner);
    if let Some(own) = school.offers.iter_mut().find(|it| it.0.id == id) {
        own.1 = lesson.map_or(Learned::Never, |it| Learned::Done(Arc::new(it)));
    }
}

/// The language that was offered for a file: by its whole name, or else by the longest ending.
pub fn offered(path: &str) -> Option<String> {
    let name = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    let school = school().read().unwrap_or_else(PoisonError::into_inner);
    let weight = |offer: &Offer| {
        if offer.names.contains(&name) {
            return usize::MAX;
        }
        let ends = |it: &&String| name.len() > it.len() && name.ends_with(it.as_str());
        let longest = offer.endings.iter().filter(ends).map(String::len);
        longest.max().unwrap_or(0)
    };
    let all = school.offers.iter().map(|it| (weight(&it.0), &it.0.id));
    // Of two that are as good, the winner has to be the same one each time.
    let best = all
        .filter(|it| it.0 > 0)
        .max_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(a.1)));
    best.map(|it| it.1.clone())
}

/// What was offered under an id, or by the name writers give it.
fn learned(language: &str) -> Way {
    let school = school().read().unwrap_or_else(PoisonError::into_inner);
    if school.offers.is_empty() || language.is_empty() {
        return Way::Plain;
    }
    let name = language.to_lowercase();
    let is_meant = |offer: &Offer| {
        offer.id == language
            || offer.title.to_lowercase() == name
            || offer.id.rsplit('/').next() == Some(&name)
            || offer
                .endings
                .iter()
                .any(|it| it.strip_prefix('.') == Some(&name))
    };
    let Some((offer, learned)) = school.offers.iter().find(|it| is_meant(&it.0)) else {
        return Way::Plain;
    };
    let id = match learned {
        Learned::Done(lesson) => return Way::Taught(Arc::clone(lesson)),
        Learned::Not => offer.id.clone(),
        Learned::Asked | Learned::Never => return Way::Plain,
    };
    drop(school);
    let mut school = self::school()
        .write()
        .unwrap_or_else(PoisonError::into_inner);
    let own = school.offers.iter_mut().find(|it| it.0.id == id);
    let is_first = own.is_some_and(|it| {
        let is_first = matches!(it.1, Learned::Not);
        if is_first {
            it.1 = Learned::Asked;
        }
        is_first
    });
    let ask = school.ask.clone().filter(|_| is_first);
    drop(school);
    if let Some(ask) = ask {
        ask(&id);
    }
    Way::Plain
}

struct Known {
    tongue: Tongue,
    words: HashMap<&'static str, Kind>,
    /// What an exclamation mark after a word makes of it.
    macros: bool,
    lifetimes: bool,
    variables: bool,
}

fn is_word(letter: char) -> bool {
    letter.is_alphanumeric() || letter == '_'
}

impl Reader {
    /// Any name of a language will do, and also the ending of a file.
    pub fn of(language: &str) -> Self {
        static ALL: OnceLock<Mutex<HashMap<&'static str, &'static Known>>> = OnceLock::new();
        let name = name(language);
        let Some(tongue) = tongue(name) else {
            return Self(learned(language));
        };
        let mut all = ALL
            .get_or_init(Mutex::default)
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // There are only so many languages, and each is made once.
        let known = all.entry(name).or_insert_with(|| {
            let mut words = HashMap::new();
            for (list, kind) in [(tongue.types, Kind::Type), (tongue.keywords, Kind::Keyword)] {
                words.extend(
                    list.split(' ')
                        .filter(|it| !it.is_empty())
                        .map(|it| (it, kind)),
                );
            }
            Box::leak(Box::new(Known {
                tongue,
                words,
                macros: name == "Rust",
                lifetimes: name == "Rust",
                variables: matches!(name, "Shell" | "PHP" | "Makefile" | "Dockerfile"),
            }))
        });
        Self(Way::Own(known))
    }

    /// Takes a line apart, without its end. Hears of everything that has a colour, in order, and says
    /// in the middle of what the next line begins.
    pub fn line(
        &self,
        line: &str,
        within: &Within,
        mut hear: impl FnMut(Kind, Range<usize>),
    ) -> Within {
        let known = match &self.0 {
            Way::Plain => return Within::Nothing,
            Way::Own(known) => known,
            Way::Taught(lesson) => {
                let before = match within {
                    Within::Rules(state) => Some(state),
                    Within::Lost => return Within::Lost,
                    _ => None,
                };
                let hear = |scope, range| hear(Kind::Scope(scope), range);
                let after = lesson.grammar.line(line, before, hear);
                return after.map_or(Within::Lost, Within::Rules);
            }
        };
        match known.tongue.manner {
            Manner::Diff => {
                let kind = match line.as_bytes().first() {
                    Some(b'+') => Kind::Added,
                    Some(b'-') => Kind::Removed,
                    Some(b'@') => Kind::Keyword,
                    _ => return Within::Nothing,
                };
                hear(kind, 0..line.len());
                Within::Nothing
            }
            Manner::Markdown => markdown(line, within, &mut hear),
            _ => known.read(line, within, &mut hear),
        }
    }

    /// Only what the next line begins in.
    pub fn next(&self, line: &str, within: &Within) -> Within {
        self.line(line, within, |_, _| {})
    }

    /// It takes long enough to read much of it that one should not wait for that.
    pub fn is_slow(&self) -> bool {
        matches!(self.0, Way::Taught(_))
    }

    pub fn is_markdown(&self) -> bool {
        matches!(self.0, Way::Own(known) if known.tongue.manner == Manner::Markdown)
    }

    /// The quotes that come in pairs, and the words the language has for itself.
    pub fn quotes(&self) -> &str {
        match &self.0 {
            Way::Own(known) => match known.tongue.manner {
                Manner::Markdown => "`",
                Manner::Diff => "",
                _ => known.tongue.quotes,
            },
            Way::Taught(_) => "\"'`",
            Way::Plain => "",
        }
    }

    pub fn words(&self) -> impl Iterator<Item = &'static str> {
        let known = match &self.0 {
            Way::Own(known) => Some(&known.words),
            _ => None,
        };
        known.into_iter().flat_map(|it| it.keys().copied())
    }

    /// What begins a comment that ends with its line, if the language has one.
    pub fn comment(&self) -> Option<&str> {
        let tongue = match &self.0 {
            Way::Plain => return None,
            Way::Own(known) => &known.tongue,
            Way::Taught(lesson) => return lesson.comment.as_deref(),
        };
        let plain = matches!(tongue.manner, Manner::Usual | Manner::Settings);
        tongue.comments.first().copied().filter(|_| plain)
    }
}

impl Known {
    fn read(
        &self,
        line: &str,
        within: &Within,
        hear: &mut dyn FnMut(Kind, Range<usize>),
    ) -> Within {
        let tongue = &self.tongue;
        let (mut at, mut in_tag) = (0, *within == Within::Tag);
        match within {
            Within::Comment => {
                let end = tongue
                    .block
                    .and_then(|it| Some(line.find(it.1)? + it.1.len()));
                hear(Kind::Comment, 0..end.unwrap_or(line.len()));
                match end {
                    Some(end) => at = end,
                    None => return Within::Comment,
                }
            }
            Within::Text(quote, triple) => {
                let (end, closed) = text_end(line, 0, *quote, *triple);
                hear(Kind::Text, 0..end);
                if !closed {
                    return within.clone();
                }
                at = end;
            }
            _ => {}
        }
        let is_settings = tongue.manner == Manner::Settings;
        while at < line.len() {
            let rest = &line[at..];
            let first = rest.chars().next().unwrap_or(' ');
            if first.is_ascii_whitespace() {
                at += 1;
                continue;
            }
            if let Some((open, close)) = tongue.block.filter(|it| rest.starts_with(it.0)) {
                let end = rest[open.len()..].find(close);
                let end = end.map(|it| at + open.len() + it + close.len());
                hear(Kind::Comment, at..end.unwrap_or(line.len()));
                match end {
                    Some(end) => at = end,
                    None => return Within::Comment,
                }
                continue;
            }
            let begins = at == 0 || line[..at].ends_with(char::is_whitespace);
            let is_comment = |it: &&str| rest.starts_with(*it) && (*it != "#" || begins);
            if tongue.comments.iter().any(is_comment) {
                hear(Kind::Comment, at..line.len());
                return Within::Nothing;
            }
            if tongue.manner == Manner::Tags && !in_tag {
                // Outside of tags there is only text.
                let Some(open) = rest.find('<') else { break };
                if open > 0 {
                    at += open;
                    continue;
                }
                let start = if rest[1..].starts_with('/') { 2 } else { 1 };
                let end = rest[start.min(rest.len())..]
                    .find(|it: char| !is_word(it) && !"-:.!".contains(it));
                let end = end.map_or(rest.len(), |it| start + it);
                if end > start {
                    hear(Kind::Keyword, at..at + end);
                    in_tag = true;
                }
                at += end.max(1);
                continue;
            }
            if in_tag && first == '>' {
                in_tag = false;
                at += 1;
                continue;
            }
            if tongue.quotes.contains(first) {
                let triple = tongue.triple
                    && rest[1..].starts_with([first])
                    && rest[2..].starts_with([first]);
                let from = at + if triple { 3 } else { 1 };
                let (end, closed) = text_end(line, from, first, triple);
                let is_name =
                    is_settings && closed && line[end..].trim_start().starts_with([':', '=']);
                hear(if is_name { Kind::Name } else { Kind::Text }, at..end);
                // A backquote goes on in the next line, and so does what has three quotes.
                if !closed && (triple || first == '`') {
                    return Within::Text(first, triple);
                }
                at = end;
                continue;
            }
            if self.lifetimes && first == '\'' {
                // A letter in quotes, or else the name of a lifetime.
                let mut letters = rest[1..].char_indices();
                let escaped = rest[1..].starts_with('\\');
                let close = if escaped {
                    // What is escaped can be a quote itself.
                    let after = rest.get(3..).and_then(|it| it.find('\''));
                    after.map(|it| it + 4)
                } else {
                    letters.nth(1).filter(|it| it.1 == '\'').map(|it| it.0 + 2)
                };
                if let Some(end) = close {
                    hear(Kind::Text, at..at + end);
                    at += end;
                    continue;
                }
                let end = rest[1..]
                    .find(|it| !is_word(it))
                    .map_or(rest.len(), |it| it + 1);
                hear(Kind::Type, at..at + end);
                at += end;
                continue;
            }
            if first.is_ascii_digit()
                || (first == '#' && tongue.manner == Manner::Styles && is_color(&rest[1..]))
            {
                let more = |it: char| is_word(it) || it == '.' || it == '%';
                let end = rest[1..]
                    .find(|it| !more(it))
                    .map_or(rest.len(), |it| it + 1);
                hear(Kind::Number, at..at + end);
                at += end;
                continue;
            }
            if "@$".contains(first) || (first == '#' && begins && !tongue.comments.contains(&"#")) {
                let end = rest[1..]
                    .find(|it| !is_word(it) && it != '-')
                    .map_or(rest.len(), |it| it + 1);
                let kind = match first {
                    '$' if self.variables || tongue.manner == Manner::Styles => Kind::Type,
                    '$' => Kind::Plain,
                    '@' if tongue.manner == Manner::Styles => Kind::Keyword,
                    '@' => Kind::Function,
                    _ if tongue.manner == Manner::Styles => Kind::Function,
                    _ => Kind::Keyword,
                };
                if end > 1 && kind != Kind::Plain {
                    hear(kind, at..at + end);
                }
                at += end;
                continue;
            }
            if is_word(first) {
                let dashes = in_tag || matches!(tongue.manner, Manner::Settings | Manner::Styles);
                let more =
                    |it: char| is_word(it) || dashes && (it == '-' || is_settings && it == '.');
                let end = rest.find(|it| !more(it)).unwrap_or(rest.len());
                let word = &rest[..end];
                let after = rest[end..].trim_start().chars().next();
                let direct = rest[end..].chars().next();
                let is_name = match tongue.manner {
                    _ if in_tag => true,
                    Manner::Settings => matches!(after, Some(':' | '=')),
                    Manner::Styles => direct == Some(':'),
                    _ => false,
                };
                let is_type = || first.is_uppercase() && word.chars().any(char::is_lowercase);
                let kind = if is_name {
                    Kind::Name
                } else if let Some(kind) = self.words.get(word) {
                    *kind
                } else if tongue.manner == Manner::Usual && is_type() {
                    Kind::Type
                } else if direct == Some('(') || self.macros && direct == Some('!') {
                    Kind::Function
                } else {
                    Kind::Plain
                };
                if kind != Kind::Plain {
                    hear(kind, at..at + end);
                }
                at += end;
                continue;
            }
            at += first.len_utf8();
        }
        if in_tag {
            Within::Tag
        } else {
            Within::Nothing
        }
    }
}

fn is_color(text: &str) -> bool {
    let length = text.find(|it| !is_word(it)).unwrap_or(text.len());
    matches!(length, 3 | 4 | 6 | 8) && text[..length].chars().all(|it| it.is_ascii_hexdigit())
}

/// Where a text ends that is read from `at` on, and whether it was closed there.
fn text_end(line: &str, at: usize, quote: char, triple: bool) -> (usize, bool) {
    let mut escaped = false;
    for (place, letter) in line[at..].char_indices() {
        let place = at + place;
        if escaped {
            escaped = false;
        } else if letter == '\\' {
            escaped = true;
        } else if letter == quote {
            if !triple {
                return (place + 1, true);
            }
            if line[place + 1..].starts_with(quote) && line[place + 2..].starts_with(quote) {
                return (place + 3, true);
            }
        }
    }
    (line.len(), false)
}

fn markdown(line: &str, within: &Within, hear: &mut dyn FnMut(Kind, Range<usize>)) -> Within {
    let start = line.len() - line.trim_start().len();
    let text = &line[start..];
    let is_fence = text.starts_with("```") || text.starts_with("~~~");
    if *within == Within::Fence || is_fence {
        hear(Kind::Text, 0..line.len());
        let goes_on = (*within == Within::Fence) != is_fence;
        return if goes_on {
            Within::Fence
        } else {
            Within::Nothing
        };
    }
    let marks = text.len() - text.trim_start_matches('#').len();
    if (1..=6).contains(&marks) && text[marks..].starts_with(' ') {
        hear(Kind::Heading, start..line.len());
        return Within::Nothing;
    }
    let mut at = start;
    let digits = text.find(|it: char| !it.is_ascii_digit()).unwrap_or(0);
    let bullet = match text.as_bytes() {
        [b'-' | b'*' | b'+' | b'>', b' ', ..] => 1,
        _ if digits > 0 && text[digits..].starts_with(". ") => digits + 1,
        _ => 0,
    };
    if bullet > 0 {
        hear(Kind::Number, start..start + bullet);
        at += bullet;
    }
    while at < line.len() {
        let rest = &line[at..];
        let first = rest.chars().next().unwrap_or(' ');
        let found = match first {
            '`' => rest[1..].find('`').map(|it| (Kind::Text, it + 2)),
            '*' | '_' => {
                let mark = if rest[1..].starts_with(first) {
                    &rest[..2]
                } else {
                    &rest[..1]
                };
                let end = rest[mark.len()..].find(mark).filter(|it| *it > 0);
                end.map(|it| (Kind::Type, it + 2 * mark.len()))
            }
            '[' => rest.find("](").and_then(|middle| {
                let end = rest[middle..].find(')')? + middle + 1;
                Some((Kind::Function, end))
            }),
            _ => None,
        };
        let (kind, length) = found.unwrap_or((Kind::Plain, first.len_utf8()));
        if kind != Kind::Plain {
            hear(kind, at..at + length);
        }
        at += length;
    }
    Within::Nothing
}

/// Takes code apart. What stays in between keeps its place, so the parts make up the whole again.
pub fn parts<'a>(text: &'a str, language: &str) -> Vec<(Kind, &'a str)> {
    let reader = Reader::of(language);
    // What has a colour, by where it is. What goes on in the next line is one part.
    let mut found: Vec<(Kind, Range<usize>)> = Vec::new();
    let (mut start, mut within) = (0, Within::Nothing);
    for line in text.split_inclusive('\n') {
        let goes_on = within != Within::Nothing;
        let mut first = true;
        let bare = line.trim_end_matches(['\n', '\r']);
        within = reader.line(bare, &within, |kind, range| {
            let range = start + range.start..start + range.end;
            match found.last_mut() {
                Some(last) if first && goes_on && last.0 == kind => last.1.end = range.end,
                _ => found.push((kind, range)),
            }
            first = false;
        });
        start += line.len();
    }
    let mut parts = Vec::new();
    let mut at = 0;
    for (kind, range) in found {
        if at < range.start {
            parts.push((Kind::Plain, &text[at..range.start]));
        }
        at = range.end;
        parts.push((kind, &text[range]));
    }
    if at < text.len() {
        parts.push((Kind::Plain, &text[at..]));
    }
    parts
}

/// Code in its colours.
pub fn spans(text: &str, language: &str, ink: &Ink) -> Vec<Span> {
    let parts = parts(text, language).into_iter();
    parts
        .map(|(kind, text)| shaded(text, ink.shade(kind)))
        .collect()
}

pub fn shaded(text: &str, shade: Shade) -> Span {
    let mut part = span(text);
    part.mono = true;
    part.color = shade.color;
    part.thickness = shade.bold.then_some(Thickness::Semibold);
    (part.italic, part.underline, part.strike) = (shade.italic, shade.underline, shade.strike);
    part
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(text: &str, language: &str) -> Vec<(Kind, String)> {
        let all = parts(text, language);
        let whole: String = all.iter().map(|it| it.1).collect();
        assert_eq!(whole, text, "nothing gets lost");
        let shown = all.into_iter().filter(|it| it.0 != Kind::Plain);
        shown.map(|it| (it.0, it.1.to_owned())).collect()
    }

    #[test]
    fn reads_code() {
        let is = |kind, text: &str| (kind, text.to_owned());
        assert_eq!(
            seen(
                "pub fn a(b: &'x Token) -> u64 { // 中文\n  b.now(\"\\\"}\") * 1_000 }",
                "rs"
            ),
            [
                is(Kind::Keyword, "pub"),
                is(Kind::Keyword, "fn"),
                is(Kind::Function, "a"),
                is(Kind::Type, "'x"),
                is(Kind::Type, "Token"),
                is(Kind::Type, "u64"),
                is(Kind::Comment, "// 中文"),
                is(Kind::Function, "now"),
                is(Kind::Text, "\"\\\"}\""),
                is(Kind::Number, "1_000"),
            ]
        );
        assert_eq!(
            seen("echo $# 'a b' # done", "bash"),
            [
                is(Kind::Keyword, "echo"),
                is(Kind::Text, "'a b'"),
                is(Kind::Comment, "# done"),
            ]
        );
        assert_eq!(seen("-a\n+b\n c", "diff").len(), 2);
        assert!(seen("whatever 'x", "").is_empty());
        assert_eq!(
            seen("let c = '\\''; 'a: loop { x!() }", "rs"),
            [
                is(Kind::Keyword, "let"),
                is(Kind::Text, "'\\''"),
                is(Kind::Type, "'a"),
                is(Kind::Keyword, "loop"),
                is(Kind::Function, "x"),
            ]
        );
        // One that is still being written.
        assert_eq!(seen("const a = `x\ny", "ts").len(), 2);
        assert_eq!(seen("/* a", "c"), [is(Kind::Comment, "/* a")]);
    }

    #[test]
    fn reads_what_is_no_program() {
        let is = |kind, text: &str| (kind, text.to_owned());
        assert_eq!(
            seen("{ \"a\": \"b\", \"c\": true }", "json"),
            [
                is(Kind::Name, "\"a\""),
                is(Kind::Text, "\"b\""),
                is(Kind::Name, "\"c\""),
                is(Kind::Keyword, "true"),
            ]
        );
        assert_eq!(
            seen("<a href=\"x\"\n id=y>if</a><!-- z -->", "html"),
            [
                is(Kind::Keyword, "<a"),
                is(Kind::Name, "href"),
                is(Kind::Text, "\"x\""),
                is(Kind::Name, "id"),
                is(Kind::Name, "y"),
                is(Kind::Keyword, "</a"),
                is(Kind::Comment, "<!-- z -->"),
            ]
        );
        assert_eq!(
            seen("# T\n- `a` **b**\n```\n# c\n```\n[d](e)", "md"),
            [
                is(Kind::Heading, "# T"),
                is(Kind::Number, "-"),
                is(Kind::Text, "`a`"),
                is(Kind::Type, "**b**"),
                is(Kind::Text, "```\n# c\n```"),
                is(Kind::Function, "[d](e)"),
            ]
        );
        assert_eq!(
            seen(".a { color: #fff; }", "css"),
            [is(Kind::Name, "color"), is(Kind::Number, "#fff")]
        );
    }

    #[test]
    fn a_line_knows_what_it_begins_in() {
        let next = |language: &str, line: &str, within| Reader::of(language).next(line, &within);
        assert_eq!(next("rs", "a /* b", Within::Nothing), Within::Comment);
        assert_eq!(next("rs", "b */ c", Within::Comment), Within::Nothing);
        assert_eq!(
            next("py", "x = \"\"\"a", Within::Nothing),
            Within::Text('"', true)
        );
        assert_eq!(
            next("py", "a\"\"\"", Within::Text('"', true)),
            Within::Nothing
        );
        assert_eq!(next("ts", "`a", Within::Nothing), Within::Text('`', false));
        assert_eq!(next("ts", "\"a", Within::Nothing), Within::Nothing);
        assert_eq!(next("whatever", "/*", Within::Nothing), Within::Nothing);
        assert_eq!(Reader::of("py").comment(), Some("#"));
        assert_eq!(Reader::of("css").comment(), None);
    }
}
