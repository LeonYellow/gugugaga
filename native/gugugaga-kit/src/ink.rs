//! What code looks like. Themes give colours to its parts by the names grammars have for them, and the
//! most exact name wins, as in VS Code.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use crate::code::Kind;
use crate::grammar::Scope;
use crate::theme::{Rgb, Rgba};

/// Colours nobody could read are left out.
const LEAST_CONTRAST: f64 = 3.0;

/// How a part of code is drawn. Without a colour it looks like any other text.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shade {
    pub color: Option<Rgba>,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

/// What a theme says of some parts: their names, with commas between them, a colour, and words such as
/// `bold italic`.
#[derive(Clone, Debug, PartialEq)]
pub struct Tint {
    pub names: String,
    pub color: Option<Rgba>,
    pub style: Option<String>,
}

#[derive(Debug)]
struct Rule {
    /// The name itself, and those it has to be within, the nearest first.
    name: Box<str>,
    within: Vec<(Box<str>, bool)>,
    color: Option<Rgba>,
    style: Option<Shade>,
}

struct Inner {
    dark: bool,
    background: Rgb,
    tints: Vec<Tint>,
    rules: Vec<Rule>,
    known: Mutex<HashMap<Scope, Shade>>,
    /// Those of the languages read without a grammar.
    own: HashMap<Kind, Shade>,
}

#[derive(Clone)]
pub struct Ink(Arc<Inner>);

impl PartialEq for Ink {
    fn eq(&self, other: &Self) -> bool {
        let (a, b) = (&self.0, &other.0);
        Arc::ptr_eq(a, b)
            || (a.dark, a.background, &a.tints) == (b.dark, b.background, &b.tints)
                && a.own == b.own
    }
}

impl std::fmt::Debug for Ink {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "Ink({} rules)", self.0.rules.len())
    }
}

/// The parts our own reader tells apart, their colours on dark and on light, and what grammars call them.
const OWN: [(Kind, u32, u32, &[&str]); 10] = [
    (
        Kind::Keyword,
        0x569cd6,
        0x0000ff,
        &["keyword", "storage.type", "storage", "keyword.control"],
    ),
    (
        Kind::Type,
        0x4ec9b0,
        0x267f99,
        &["entity.name.type", "support.type", "support.class"],
    ),
    (
        Kind::Function,
        0xdcdcaa,
        0x795e26,
        &["entity.name.function", "support.function"],
    ),
    (
        Kind::Name,
        0x9cdcfe,
        0x0451a5,
        &[
            "support.type.property-name",
            "variable.other.property",
            "entity.other.attribute-name",
        ],
    ),
    (Kind::Text, 0xce9178, 0xa31515, &["string", "string.quoted"]),
    (
        Kind::Number,
        0xb5cea8,
        0x098658,
        &["constant.numeric", "constant"],
    ),
    (Kind::Comment, 0x6a9955, 0x008000, &["comment"]),
    (
        Kind::Heading,
        0x569cd6,
        0x800000,
        &["markup.heading", "entity.name.section"],
    ),
    (Kind::Added, 0x81b88b, 0x587c0c, &["markup.inserted"]),
    (Kind::Removed, 0xe5786d, 0xad0707, &["markup.deleted"]),
];

/// Brackets within each other, on dark and on light. After the last the first comes again.
const BRACKETS: [(u32, u32); 3] = [
    (0xffd700, 0x0431fa),
    (0xda70d6, 0x319331),
    (0x179fff, 0x7b3814),
];

/// `string.quoted` is a kind of `string`.
fn is_kind_of(name: &str, wanted: &str) -> bool {
    name.strip_prefix(wanted)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

impl Rule {
    fn read(tint: &Tint) -> Vec<Self> {
        let style = tint.style.as_deref().map(|it| Shade {
            color: None,
            bold: it.contains("bold"),
            italic: it.contains("italic"),
            underline: it.contains("underline"),
            strike: it.contains("strikethrough"),
        });
        let one = |names: &str| {
            let mut names = names.split_whitespace().rev();
            let name = names.next()?.into();
            let (mut within, mut direct) = (Vec::new(), false);
            for next in names {
                if next == ">" {
                    direct = true;
                } else {
                    within.push((next.into(), std::mem::take(&mut direct)));
                }
            }
            Some(Self {
                name,
                within,
                color: tint.color,
                style,
            })
        };
        tint.names.split(',').filter_map(one).collect()
    }

    fn fits(&self, name: &str, around: &[Arc<str>]) -> bool {
        if !is_kind_of(name, &self.name) {
            return false;
        }
        let mut around = around.iter().rev();
        self.within.iter().all(|(wanted, direct)| {
            if *direct {
                around.next().is_some_and(|it| is_kind_of(it, wanted))
            } else {
                around.any(|it| is_kind_of(it, wanted))
            }
        })
    }

    /// The more exact, the greater.
    fn weight(&self) -> (usize, Vec<usize>, usize) {
        let own = self.name.split('.').count();
        let within = self.within.iter().map(|it| it.0.len()).collect();
        (own, within, self.within.len())
    }
}

impl Inner {
    /// What a part looks like that is in others, whose look it takes over where it has none.
    fn within(&self, name: &str, around: &[Arc<str>], mut shade: Shade) -> Shade {
        // The last of those that are as exact as each other wins.
        let fits = |it: &&Rule| it.fits(name, around);
        let best = |has: fn(&Rule) -> bool| {
            let all = self.rules.iter().filter(|it| has(it)).filter(fits);
            all.max_by_key(|it| it.weight())
        };
        if let Some(rule) = best(|it| it.color.is_some()) {
            shade.color = rule.color;
        }
        if let Some(style) = best(|it| it.style.is_some()).and_then(|it| it.style) {
            shade = Shade {
                color: shade.color,
                ..style
            };
        }
        shade
    }
}

impl Ink {
    /// `tints` are those of a theme, or none for the colours we use ourselves.
    pub fn new(dark: bool, background: Rgb, tints: Vec<Tint>, keeps_own: bool) -> Self {
        let mut rules: Vec<Rule> = tints.iter().flat_map(Rule::read).collect();
        for rule in &mut rules {
            let solid = rule.color.map(|it| it.over(background));
            let seen = solid.filter(|it| it.contrast(background) >= LEAST_CONTRAST);
            rule.color = seen.map(|rgb| Rgba { rgb, alpha: 1.0 });
        }
        let mut inner = Inner {
            dark,
            background,
            tints,
            rules,
            known: Mutex::default(),
            own: HashMap::new(),
        };
        for (kind, on_dark, on_light, names) in OWN {
            let color = Rgba::hex(if dark { on_dark } else { on_light });
            let mut shade = Shade::default();
            if !keeps_own {
                let all = names.iter().map(|it| inner.within(it, &[], shade));
                shade = all
                    .reduce(|a, b| if a.color.is_some() { a } else { b })
                    .unwrap_or(shade);
            }
            let seen = color.rgb.contrast(background) >= LEAST_CONTRAST;
            shade.color = shade.color.or_else(|| seen.then_some(color));
            inner.own.insert(kind, shade);
        }
        Self(Arc::new(inner))
    }

    pub fn dark(&self) -> bool {
        self.0.dark
    }

    pub fn shade(&self, kind: Kind) -> Shade {
        match kind {
            Kind::Scope(scope) => self.scope(scope),
            Kind::Bracket(within) => {
                let (dark, light) = BRACKETS[within as usize % BRACKETS.len()];
                let color = Rgba::hex(if self.0.dark { dark } else { light });
                Shade {
                    color: Some(color),
                    ..Shade::default()
                }
            }
            other => self.0.own.get(&other).copied().unwrap_or_default(),
        }
    }

    fn scope(&self, scope: Scope) -> Shade {
        let known = self.0.known.lock();
        let mut known = known.unwrap_or_else(PoisonError::into_inner);
        if let Some(shade) = known.get(&scope) {
            return *shade;
        }
        let path = scope.path();
        let shade = path
            .iter()
            .enumerate()
            .fold(Shade::default(), |shade, (at, name)| {
                self.0.within(name, &path[..at], shade)
            });
        known.insert(scope, shade);
        shade
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_most_exact_name_wins() {
        let tint = |names: &str, color: Option<u32>, style: Option<&str>| Tint {
            names: names.into(),
            color: color.map(Rgba::hex),
            style: style.map(Into::into),
        };
        let ink = Ink::new(
            true,
            Rgb::hex(0x101010),
            vec![
                tint("string, constant.character", Some(0xff8800), None),
                tint("string.quoted", None, Some("italic")),
                tint("meta.tag string.quoted", Some(0x00ff00), None),
                tint("source.a > keyword", Some(0x0088ff), Some("bold underline")),
                tint("comment", Some(0x111111), None),
                tint("string", Some(0xffff00), None),
            ],
            false,
        );
        let shade = |names: &str| ink.shade(Kind::Scope(Scope::default().with(names)));
        let color = |names: &str| shade(names).color.map(|it| it.rgb);
        // The later of two that say the same of it, and not a name that only begins alike.
        assert_eq!(color("source.a string.x"), Some(Rgb::hex(0xffff00)));
        assert_eq!(color("source.a stringy"), None);
        assert_eq!(
            color("source.a string.quoted.double"),
            Some(Rgb::hex(0xffff00))
        );
        assert!(shade("source.a string.quoted.double").italic);
        assert_eq!(
            color("meta.tag.b x string.quoted"),
            Some(Rgb::hex(0x00ff00))
        );
        // What is in something looks like it, unless it has a look of its own.
        assert_eq!(color("string punctuation.begin"), Some(Rgb::hex(0xffff00)));
        assert_eq!(
            color("string constant.character.escape"),
            Some(Rgb::hex(0xff8800))
        );
        assert!(shade("source.a keyword.control").bold);
        assert_eq!(color("source.a meta.x keyword.control"), None);
        // Nobody could read this.
        assert_eq!(color("comment.line"), None);
        assert_eq!(ink.shade(Kind::Text).color, Some(Rgba::hex(0xffff00)));
        assert_eq!(ink.shade(Kind::Number).color, Some(Rgba::hex(0xb5cea8)));
        assert_eq!(ink.shade(Kind::Plain), Shade::default());
    }
}
