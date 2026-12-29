//! What an editor finds out about a text by itself: which lines belong to the one above them, which
//! brackets go together, where a word stands again, and letters that only look like others.

use std::ops::Range;

/// Where a tab ends.
const TAB: usize = 4;
/// Nobody looks at more places than this.
const MOST: usize = 5000;

/// How far a line is set in, or nothing when it is blank.
pub fn depth(line: &str) -> Option<usize> {
    let mut columns = 0;
    for letter in line.chars() {
        match letter {
            ' ' => columns += 1,
            '\t' => columns += TAB - columns % TAB,
            '\r' => {}
            _ => return Some(columns),
        }
    }
    None
}

/// Lines with what belongs to them, from the first to after the last: those that are set in further, and
/// what stands between `#region` and `#endregion`. They come in order, each before those in it.
pub fn regions(text: &str) -> Vec<Range<usize>> {
    let mut all = Vec::new();
    // Lines whose end was not found yet, and how far each is set in.
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut named: Vec<usize> = Vec::new();
    let (mut last, mut count) = (0, 0);
    for (at, line) in text.split('\n').enumerate() {
        count = at + 1;
        let Some(own) = depth(line) else { continue };
        while let Some((start, _)) = open.pop_if(|it| it.1 >= own) {
            if last > start {
                all.push(start..last + 1);
            }
        }
        let mark = line
            .trim_start()
            .trim_start_matches(['/', '#', '-', '*', '<', '!', ' ']);
        if line.contains("#region") && mark.starts_with("region") {
            named.push(at);
        } else if line.contains("#endregion") && mark.starts_with("endregion") {
            all.extend(named.pop().map(|it| it..at + 1));
        } else {
            open.push((at, own));
        }
        last = at;
    }
    let rest = open.into_iter().filter(|it| last > it.0);
    all.extend(rest.map(|it| it.0..(last + 1).min(count)));
    all.sort_by_key(|it| (it.start, std::cmp::Reverse(it.end)));
    all.dedup_by_key(|it| it.start);
    all
}

/// The same for Markdown: a heading goes on until the next one that is as high.
pub fn chapters(text: &str) -> Vec<Range<usize>> {
    let mut all = Vec::new();
    let mut open: Vec<(usize, usize)> = Vec::new();
    let mut fence: Option<usize> = None;
    let (mut last, mut end) = (0, 0);
    for (at, line) in text.split('\n').enumerate() {
        let own = line.trim_start();
        if own.starts_with("```") || own.starts_with("~~~") {
            match fence.take() {
                Some(start) => all.push(start..at + 1),
                None => fence = Some(at),
            }
        }
        let marks = own.len() - own.trim_start_matches('#').len();
        let is_heading = (1..=6).contains(&marks) && own[marks..].starts_with(' ');
        if fence.is_none() && is_heading {
            while let Some((start, _)) = open.pop_if(|it| it.1 >= marks) {
                if last > start {
                    all.push(start..last + 1);
                }
            }
            open.push((at, marks));
        }
        if !own.is_empty() {
            last = at;
        }
        end = at;
    }
    let rest = open.into_iter().filter(|it| last > it.0);
    all.extend(rest.map(|it| it.0..(last + 1).min(end + 1)));
    all.sort_by_key(|it| (it.start, std::cmp::Reverse(it.end)));
    all
}

/// Those a line is in, the outermost first.
pub fn around(regions: &[Range<usize>], line: usize) -> Vec<Range<usize>> {
    let before = regions.partition_point(|it| it.start < line);
    let holds = regions[..before].iter().filter(|it| it.end > line);
    holds.cloned().collect()
}

/// Which of the three pairs a bracket is of, and whether it opens.
pub fn bracket(letter: char) -> Option<(usize, bool)> {
    let at = "([{)]}".find(letter)?;
    Some((at % 3, at < 3))
}

pub fn is_word(letter: char) -> bool {
    letter.is_alphanumeric() || letter == '_' || letter == '$'
}

/// The word around a place in a line, both in UTF-16 units.
pub fn word_at(line: &str, at: usize) -> Option<Range<usize>> {
    let (mut unit, mut start) = (0, None);
    for letter in line.chars() {
        if is_word(letter) {
            start.get_or_insert(unit);
        } else if let Some(start) = start.take().filter(|_| unit >= at) {
            return (start <= at).then_some(start..unit);
        }
        unit += letter.len_utf16();
    }
    start
        .filter(|it| *it <= at && unit >= at)
        .map(|it| it..unit)
}

/// Where a text stands in another, in UTF-16 units. `whole` leaves out those within longer words.
pub fn places(text: &str, wanted: &str, whole: bool) -> Vec<Range<usize>> {
    if wanted.is_empty() {
        return Vec::new();
    }
    let long = wanted.encode_utf16().count();
    let (mut unit, mut byte) = (0, 0);
    let is_free = |at: usize| {
        let before = text[..at].chars().next_back();
        let after = text[at + wanted.len()..].chars().next();
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    };
    let found = text.match_indices(wanted).map(|it| it.0);
    let found = found.filter(|it| !whole || is_free(*it));
    let found = found.map(|at| {
        unit += text[byte..at].encode_utf16().count();
        byte = at;
        unit..unit + long
    });
    found.take(MOST).collect()
}

/// Letters of other scripts that look just like one of ours.
const ALIKE: &[(&str, &str)] = &[
    ("аеорсухіјѕԁһӏԛԝ", "aeopcyxijsdhlqw"),
    ("АВЕКМНОРСТХІЈЅҮԌ", "ABEKMHOPCTXIJSYG"),
    ("ΑΒΕΖΗΙΚΜΝΟΡΤΥΧ", "ABEZHIKMNOPTYX"),
    ("οаⅰⅼⅽⅾⅿ", "oailcdm"),
    ("‐‑‒–−", "-----"),
    ("‘’‚′", "'''',"),
    ("“”″", "\"\"\""),
    ("；﹔", ";;"),
];

/// Letters nobody sees, or that turn a text around.
pub fn is_unseen(letter: char) -> bool {
    matches!(letter,
        '\u{00a0}' | '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
        | '\u{180b}'..='\u{180e}' | '\u{2000}'..='\u{200f}' | '\u{2028}'..='\u{202f}' | '\u{205f}'..='\u{206f}'
        | '\u{2800}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}')
}

/// What a letter is taken for, when it is another one.
pub fn looks_like(letter: char) -> Option<char> {
    if letter.is_ascii() {
        return None;
    }
    ALIKE.iter().find_map(|(all, like)| {
        let at = all.chars().position(|it| it == letter)?;
        like.chars().nth(at)
    })
}

/// The letters of a line that are not what they look like, in UTF-16 units. In a word of another script
/// they are at home, and between letters of one that is written without gaps these signs are too.
pub fn odd(line: &str) -> Vec<(Range<usize>, char)> {
    let letters: Vec<char> = line.chars().collect();
    let mut all = Vec::new();
    let mut unit = 0;
    for (at, letter) in letters.iter().enumerate() {
        let own = unit..unit + letter.len_utf16();
        unit = own.end;
        if letter.is_ascii() {
            continue;
        }
        if is_unseen(*letter) {
            // It joins the parts of some pictures and letters.
            let joins = matches!(letter, '\u{200d}' | '\u{200c}');
            let next = letters.get(at + 1).is_some_and(|it| !it.is_ascii());
            if !(joins && next) {
                all.push((own, *letter));
            }
            continue;
        }
        if looks_like(*letter).is_none() {
            continue;
        }
        let is_plain = if letter.is_alphabetic() {
            let word = |it: &&char| it.is_alphabetic();
            let before = letters[..at].iter().rev().take_while(word);
            let after = letters[at + 1..].iter().take_while(word);
            let mut others = before.chain(after).peekable();
            others.peek().is_some() && others.any(char::is_ascii)
        } else {
            let near = [at.checked_sub(1), Some(at + 1)];
            let mut near = near.into_iter().flatten().filter_map(|it| letters.get(it));
            near.all(char::is_ascii) && !line.chars().any(is_wide)
        };
        if is_plain {
            all.push((own, *letter));
        }
    }
    all
}

/// Chinese, Japanese and Korean, where other signs are usual.
fn is_wide(letter: char) -> bool {
    matches!(letter, '\u{3000}'..='\u{30ff}' | '\u{3400}'..='\u{9fff}' | '\u{ac00}'..='\u{d7af}' | '\u{ff00}'..='\u{ffef}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_belongs_together() {
        let text =
            "fn a() {\n    if b {\n        c\n\n        d\n    }\n}\n\nfn e() {\n}\nf:\n\tg\n";
        assert_eq!(regions(text), [0..6, 1..5, 10..12]);
        assert!(regions("a\nb\n\nc").is_empty());
        let text = "// #region x\na\n  b\n// #endregion\nc";
        assert_eq!(regions(text), [0..4, 1..3]);
        let all = regions("a\n  b\n    c\n  d\ne");
        assert_eq!(all, [0..4, 1..3]);
        assert_eq!(around(&all, 2), [0..4, 1..3]);
        assert_eq!(around(&all, 1), std::slice::from_ref(&(0..4)));
        assert!(around(&all, 0).is_empty() && around(&all, 4).is_empty());
    }

    #[test]
    fn finds_chapters() {
        let text = "# a\nx\n## b\ny\n\n## c\n```\n# no\n```\n# d\nz\n";
        assert_eq!(chapters(text), [0..9, 2..4, 5..9, 6..9, 9..11]);
    }

    #[test]
    fn finds_words() {
        assert_eq!(word_at("let 名字 = b1;", 5), Some(4..6));
        assert_eq!(word_at("let 名字 = b1;", 4), Some(4..6));
        assert_eq!(word_at("let 名字 = b1;", 7), None);
        assert_eq!(word_at("let 名字 = b1", 11), Some(9..11));
        assert_eq!(places("ab a 😀a ba a", "a", true), [3..4, 7..8, 12..13]);
        assert_eq!(places("ab a 😀a", "a", false), [0..1, 3..4, 7..8]);
        assert_eq!(places("aaaa", "aa", false), [0..2, 2..4]);
    }

    #[test]
    fn finds_letters_that_only_look_right() {
        // The second letter is a Cyrillic one.
        assert_eq!(odd("lаst = 1"), [(1..2, 'а')]);
        assert!(odd("привет мир, а это а").is_empty());
        assert_eq!(odd("a\u{200b}b"), [(1..2, '\u{200b}')]);
        assert!(odd("👩\u{200d}💻").is_empty());
        // In a sentence that is written like this they are what they should be.
        assert!(odd("他说“好”；然后").is_empty());
        assert_eq!(odd("x = “a”").len(), 2);
    }
}
