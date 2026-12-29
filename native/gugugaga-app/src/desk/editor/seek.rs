//! Finds a text or an expression in a file, and what stands there instead when it is replaced.

use grep_matcher::{Captures, Matcher};
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use std::ops::Range;

/// More than anyone steps through.
const MOST: usize = 20_000;

/// What somebody looks for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Wanted {
    pub text: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

/// None when it is no regular expression.
fn matcher(wanted: &Wanted) -> Option<RegexMatcher> {
    RegexMatcherBuilder::new()
        .case_insensitive(!wanted.case)
        .word(wanted.word)
        .fixed_strings(!wanted.regex)
        .multi_line(true)
        .build(&wanted.text)
        .ok()
}

/// Where it is, in bytes.
pub fn places(text: &str, wanted: &Wanted) -> Option<Vec<Range<usize>>> {
    if wanted.text.is_empty() {
        return Some(Vec::new());
    }
    let mut all = Vec::new();
    let _ = matcher(wanted)?.find_iter(text.as_bytes(), |it| {
        // An expression can also fit nothing at all.
        if it.end() > it.start() {
            all.push(it.start()..it.end());
        }
        all.len() < MOST
    });
    Some(all)
}

/// The same places in UTF-16 units. They come in order.
fn in_units(text: &str, all: &[Range<usize>]) -> Vec<Range<usize>> {
    let (mut at, mut units) = (0, 0);
    let mut to = |byte: usize| {
        units += text[at..byte].encode_utf16().count();
        at = byte;
        units
    };
    all.iter().map(|it| to(it.start)..to(it.end)).collect()
}

/// Where it is, in UTF-16 units. None when it is no regular expression.
pub fn find(text: &str, wanted: &Wanted) -> Option<Vec<Range<usize>>> {
    Some(in_units(text, &places(text, wanted)?))
}

/// Each of these places, in UTF-16 units, with what stands there afterwards. In an expression `$1`
/// is what its first group found.
pub fn replaced(text: &str, wanted: &Wanted, with: &str) -> Vec<(Range<usize>, String)> {
    let Some(matcher) = matcher(wanted).filter(|_| !wanted.text.is_empty()) else {
        return Vec::new();
    };
    let Ok(mut groups) = matcher.new_captures() else {
        return Vec::new();
    };
    let (mut all, mut new) = (Vec::new(), Vec::new());
    let _ = matcher.captures_iter(text.as_bytes(), &mut groups, |found| {
        let Some(it) = found.get(0).filter(|it| it.end() > it.start()) else {
            return true;
        };
        let mut made = with.as_bytes().to_vec();
        if wanted.regex {
            made.clear();
            let group = |name: &str| matcher.capture_index(name);
            found.interpolate(group, text.as_bytes(), with.as_bytes(), &mut made);
        }
        all.push(it.start()..it.end());
        new.push(String::from_utf8_lossy(&made).into_owned());
        true
    });
    in_units(text, &all).into_iter().zip(new).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(text: &str, how: &str) -> Wanted {
        Wanted {
            text: text.into(),
            case: how.contains('c'),
            word: how.contains('w'),
            regex: how.contains('r'),
        }
    }

    #[test]
    fn finds_places_in_units() {
        let text = "你好 Foo😀foo\nfood";
        assert_eq!(
            find(text, &wanted("foo", "")),
            Some(vec![3..6, 8..11, 12..15])
        );
        assert_eq!(find(text, &wanted("foo", "c")), Some(vec![8..11, 12..15]));
        assert_eq!(find(text, &wanted("foo", "w")).unwrap().len(), 2);
        assert_eq!(
            find(text, &wanted("^fo+", "r")),
            Some(std::iter::once(12..15).collect())
        );
        assert_eq!(find(text, &wanted("x*", "r")), Some(vec![]));
        assert_eq!(find(text, &wanted("(", "r")), None);
        assert_eq!(find(text, &wanted("(", "")), Some(vec![]));
        assert_eq!(find(text, &wanted("", "r")), Some(vec![]));
    }

    #[test]
    fn makes_what_stands_there_instead() {
        let made =
            |text: &str, how: &str, with: &str| replaced("a=1, b=2", &wanted(text, how), with);
        assert_eq!(
            made(r"(\w)=(\d)", "r", "$2:${1}"),
            [(0..3, "1:a".to_owned()), (5..8, "2:b".to_owned())]
        );
        // Only an expression has groups.
        assert_eq!(made("a=", "", "$1"), [(0..2, "$1".to_owned())]);
        assert!(made("(", "r", "").is_empty());
    }
}
