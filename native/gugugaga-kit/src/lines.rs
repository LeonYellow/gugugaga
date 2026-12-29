//! Where the lines of a text begin, kept in step with every change, and what each of them begins in the
//! middle of. Everything is counted in UTF-16 units, as the system does.

use std::ops::Range;

use crate::code::Within;

pub struct Lines {
    starts: Vec<usize>,
    states: Vec<Within>,
    /// How many more brackets each line opens than it closes, as far as it was read.
    opens: Vec<i32>,
    /// So many of the states are right. The others are found out when somebody looks there.
    known: usize,
    /// These were right before a change. If one of them turns out to be right still, all after it are.
    hoped: Range<usize>,
    length: usize,
}

impl Default for Lines {
    fn default() -> Self {
        Self {
            starts: vec![0],
            states: vec![Within::Nothing],
            opens: vec![0],
            known: 1,
            hoped: 0..0,
            length: 0,
        }
    }
}

/// How long a text is, and where in it lines begin after the first.
fn breaks(text: &str) -> (usize, Vec<usize>) {
    let (mut units, mut all) = (0, Vec::new());
    for byte in text.bytes() {
        units += match byte {
            // The rest of a letter that was counted already.
            0x80..=0xbf => 0,
            0xf0..=0xff => 2,
            _ => 1,
        };
        if byte == b'\n' {
            all.push(units);
        }
    }
    (units, all)
}

impl Lines {
    pub fn count(&self) -> usize {
        self.starts.len()
    }

    pub fn start(&self, line: usize) -> usize {
        self.starts.get(line).copied().unwrap_or(self.length)
    }

    /// Where a line ends, before its break.
    pub fn end(&self, line: usize) -> usize {
        match self.starts.get(line + 1) {
            Some(next) => next - 1,
            None => self.length,
        }
    }

    /// The line something is in.
    pub fn at(&self, unit: usize) -> usize {
        self.starts.partition_point(|it| *it <= unit).max(1) - 1
    }

    /// So many units from `at` on were replaced by a text.
    pub fn edit(&mut self, at: usize, old: usize, new: &str) {
        let line = self.at(at);
        let (units, mut breaks) = breaks(new);
        let gone = self.starts.partition_point(|it| *it <= at + old);
        for start in &mut self.starts[gone..] {
            *start = *start - old + units;
        }
        for start in &mut breaks {
            *start += at;
        }
        let added = breaks.len();
        self.starts.splice(line + 1..gone, breaks);
        let unknown = std::iter::repeat_n(Within::Nothing, added);
        self.states.splice(line + 1..gone, unknown);
        let unread = std::iter::repeat_n(0, added);
        self.opens.splice(line + 1..gone, unread);
        let hoped = if self.hoped.end > self.known {
            self.hoped.clone()
        } else {
            0..self.known
        };
        let moved = |at: usize| {
            if at >= gone {
                at - (gone - line - 1) + added
            } else {
                at.min(line + 1)
            }
        };
        self.hoped = moved(hoped.start).max(line + 1 + added)..moved(hoped.end);
        self.known = self.known.min(line + 1);
        self.length = self.length - old + units;
    }

    /// What a line begins in the middle of. `next` reads a line, given by where it starts and ends, and
    /// says it of the one after, together with how many brackets stay open in it. It can also say that
    /// there is no time for that, and then none is known.
    pub fn state(
        &mut self,
        line: usize,
        mut next: impl FnMut(usize, usize, &Within) -> Option<(Within, i32)>,
    ) -> Option<Within> {
        let line = line.min(self.count() - 1);
        while self.known <= line {
            let before = self.known - 1;
            let (start, end) = (self.start(before), self.end(before));
            let (state, opens) = next(start, end, &self.states[before])?;
            self.opens[before] = opens;
            if self.hoped.contains(&self.known) && self.states[self.known] == state {
                self.known = self.hoped.end;
                self.hoped = 0..0;
            } else {
                self.states[self.known] = state;
                self.known += 1;
            }
        }
        Some(self.states[line].clone())
    }

    /// How many brackets are open where a line begins, once [`Self::state`] is known of it.
    pub fn open_at(&self, line: usize) -> i32 {
        self.opens[..line.min(self.count())].iter().sum()
    }

    /// Everything has to be read again, in another language.
    pub fn forget(&mut self) {
        self.known = 1;
        self.hoped = 0..0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str) -> Lines {
        let mut lines = Lines::default();
        lines.edit(0, 0, text);
        lines
    }

    #[test]
    fn follows_every_change() {
        let mut text = "ab\n你好😀\n\nend".to_owned();
        let mut lines = of(&text);
        assert_eq!(lines.starts, [0, 3, 8, 9]);
        assert_eq!(
            (lines.end(0), lines.end(1), lines.end(2), lines.end(3)),
            (2, 7, 8, 12)
        );
        assert_eq!(
            [0, 2, 3, 8, 11, 99].map(|it| lines.at(it)),
            [0, 0, 1, 2, 3, 3]
        );
        // Each change is made to the text as well, and the lines are the same as if read anew.
        for (at, old, new) in [
            (0, 0, "x\ny"),
            (2, 3, ""),
            (4, 0, "\n\n\n"),
            (0, 6, "a"),
            (1, 1, "\n"),
            (0, 0, "\n"),
        ] {
            let units: Vec<u16> = text.encode_utf16().collect();
            let mut changed = units[..at].to_vec();
            changed.extend(new.encode_utf16());
            changed.extend(&units[at + old..]);
            text = String::from_utf16(&changed).unwrap();
            lines.edit(at, old, new);
            let anew = of(&text);
            assert_eq!(lines.starts, anew.starts, "{text:?}");
            assert_eq!(
                (lines.length, lines.states.len()),
                (anew.length, anew.starts.len())
            );
        }
    }

    #[test]
    fn reads_only_what_it_must() {
        let mut lines = of("a\n/*\nb\n*/\nc");
        assert_eq!(lines.starts, [0, 2, 5, 7, 10]);
        let mut read = Vec::new();
        let mut next = |start: usize, _: usize, within: &Within| {
            read.push(start);
            let state = match start {
                2 => Within::Comment,
                7 => Within::Nothing,
                _ => within.clone(),
            };
            Some((state, 1))
        };
        assert_eq!(lines.state(2, &mut next), Some(Within::Comment));
        assert_eq!(lines.state(4, &mut next), Some(Within::Nothing));
        assert_eq!(lines.state(1, &mut next), Some(Within::Nothing));
        assert_eq!(read, [0, 2, 5, 7]);
        assert_eq!((lines.open_at(0), lines.open_at(3)), (0, 3));
        // After a change the lines from there on are read again, until nothing is different.
        lines.edit(6, 0, "x");
        read.clear();
        lines.state(4, |start, _, within| {
            read.push(start);
            Some((within.clone(), 0))
        });
        assert_eq!(read, [5]);
        // There may be no time for it.
        lines.edit(0, 0, "x");
        assert_eq!(lines.state(4, |_, _, _| None), None);
    }

    /// Lines with `(` and `)` in them, each of which changes what the next begins in.
    #[test]
    fn stops_where_nothing_is_different() {
        let next = |text: &str, read: &mut usize, start: usize, end: usize, within: &Within| {
            *read += 1;
            let line = &text[start..end];
            let open = line.contains('(') || (*within == Within::Comment && !line.contains(')'));
            let state = if open {
                Within::Comment
            } else {
                Within::Nothing
            };
            Some((state, 0))
        };
        let anew = |text: &str| {
            let mut lines = of(text);
            let last = lines.count() - 1;
            lines.state(last, |start, end, within| {
                next(text, &mut 0, start, end, within)
            });
            lines.states
        };
        let mut text = "a\n(b\nc\nd)\n".to_owned() + &"e\n".repeat(200);
        let mut lines = of(&text);
        let mut read = 0;
        let last = |lines: &Lines| lines.count() - 1;
        lines.state(last(&lines), |a, b, within| {
            next(&text, &mut read, a, b, within)
        });
        assert_eq!(read, lines.count() - 1);
        // Each is given by where it is made, and how many lines have to be read after it.
        for (at, old, new, wanted) in [
            (0, 0, "x", 1),
            (5, 0, "\n\n", 3),
            (3, 1, "", 7),
            (3, 0, "(", 7),
            (40, 3, "z", 1),
        ] {
            text.replace_range(at..at + old, new);
            lines.edit(at, old, new);
            read = 0;
            lines.state(last(&lines), |a, b, within| {
                next(&text, &mut read, a, b, within)
            });
            assert_eq!(lines.states, anew(&text), "{at}");
            assert!(read <= wanted, "{at}: {read}");
        }
        // Two changes, the first of which nobody has looked at yet.
        text.replace_range(20..20, "(");
        lines.edit(20, 0, "(");
        text.replace_range(30..30, "\n)\n");
        lines.edit(30, 0, "\n)\n");
        read = 0;
        lines.state(last(&lines), |a, b, within| {
            next(&text, &mut read, a, b, within)
        });
        assert_eq!(lines.states, anew(&text));
        assert!(read < 12, "{read}");
    }
}
