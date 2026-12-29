//! Conflicts git left in a file: where they are, and settling them one by one.

use gugugaga_kit::editor::{shown, Between, Height, Spot, Tint, Zone};
use gugugaga_kit::element::*;
use std::rc::Rc;

use super::{Content, Document};
use crate::desk::compare::solid;
use crate::desk::parts::*;
use crate::desk::Desk;

/// Git makes its signs at least this long.
const SHORTEST: usize = 7;

/// Where one is, by lines counted from zero: its first sign, what both began with if git tells, the
/// sign in the middle, and the last one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clash {
    pub start: usize,
    pub base: Option<usize>,
    pub middle: usize,
    pub end: usize,
    /// What git calls either side.
    pub names: (String, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Ours,
    Theirs,
    Both,
}

/// So many of these signs begin a line.
fn run(line: &str, sign: char) -> usize {
    line.chars().take_while(|it| *it == sign).count()
}

/// Signs are longer when what is between them has some itself, which are no signs then.
pub fn clashes(text: &str) -> Vec<Clash> {
    struct Open {
        long: usize,
        clash: Clash,
        has_middle: bool,
    }
    let mut all = Vec::new();
    let mut open: Option<Open> = None;
    for (at, line) in text.lines().enumerate() {
        let name = |long: usize| line[long..].trim().to_owned();
        let begins = run(line, '<');
        if begins >= SHORTEST && open.as_ref().is_none_or(|it| begins <= it.long) {
            open = Some(Open {
                long: begins,
                clash: Clash {
                    start: at,
                    base: None,
                    middle: at,
                    end: at,
                    names: (name(begins), String::new()),
                },
                has_middle: false,
            });
            continue;
        }
        let Some(own) = &mut open else { continue };
        if run(line, '|') == own.long && !own.has_middle {
            own.clash.base = Some(at);
        } else if run(line, '=') == own.long && line.len() == own.long && !own.has_middle {
            (own.clash.middle, own.has_middle) = (at, true);
        } else if run(line, '>') == own.long {
            own.clash.end = at;
            own.clash.names.1 = name(own.long);
            all.extend(open.take().filter(|it| it.has_middle).map(|it| it.clash));
        }
    }
    all
}

impl Clash {
    /// What stands there instead once somebody has decided.
    fn settled(&self, lines: &[&str], side: Side) -> String {
        let ours = &lines[self.start + 1..self.base.unwrap_or(self.middle)];
        let theirs = &lines[self.middle + 1..self.end];
        match side {
            Side::Ours => ours.concat(),
            Side::Theirs => theirs.concat(),
            Side::Both => ours.concat() + &theirs.concat(),
        }
    }
}

/// What has to be replaced, in UTF-16 units, to settle some of the conflicts of a text.
fn settling(text: &str, some: &[Clash], side: Side) -> Vec<(std::ops::Range<usize>, String)> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut units = Vec::with_capacity(lines.len() + 1);
    let mut unit = 0;
    for line in &lines {
        units.push(unit);
        unit += line.encode_utf16().count();
    }
    units.push(unit);
    let one = |it: &Clash| (units[it.start]..units[it.end + 1], it.settled(&lines, side));
    some.iter().map(one).collect()
}

impl Document {
    /// Finds out again which conflicts there are.
    pub(super) fn count_clashes(&mut self) {
        let text = self.text().filter(|it| it.contains("<<<<<<<"));
        let found = text.map(|it| clashes(&it)).unwrap_or_default();
        self.had_clashes |= !found.is_empty();
        if *self.clashes != found {
            self.clashes = Rc::new(found);
        }
    }
}

impl Desk {
    /// Shows the conflicts of a file in its editor, or only its text when it has none.
    pub(super) fn dress_clashes(&mut self, path: &str) {
        let Some(document) = self.document(path) else {
            return;
        };
        let Some(editor) = document.editor().cloned() else {
            return;
        };
        let clashes = Rc::clone(&document.clashes);
        let dressed = (!clashes.is_empty()).then(|| ("clashes".to_owned(), document.round));
        if document.dressed == dressed {
            return;
        }
        editor.set_picks(false);
        if clashes.is_empty() {
            editor.show_alone();
        } else {
            let (between, zones) = self.between_clashes(path, &clashes);
            editor.part();
            editor.show_between(between, zones);
        }
        if let Some(document) = self.document_mut(path) {
            document.dressed = dressed;
        }
    }

    fn between_clashes(&self, path: &str, clashes: &[Clash]) -> (Between, Vec<Zone>) {
        let theme = &self.theme;
        let mut between = Between::default();
        let mut zones = Vec::new();
        let count = clashes.len();
        for (at, clash) in clashes.iter().enumerate() {
            let sign = theme.destructive.alpha(0.12);
            let (ours, theirs) = (theme.git_modified.alpha(0.14), theme.info.alpha(0.13));
            let ends = clash.base.unwrap_or(clash.middle);
            let mut tint = |lines: std::ops::Range<usize>, color| {
                if !lines.is_empty() {
                    between.tints.push(Tint {
                        lines,
                        color,
                        sign: "",
                    });
                }
            };
            tint(clash.start..clash.start + 1, sign);
            tint(clash.start + 1..ends, ours);
            if let Some(base) = clash.base {
                tint(base..base + 1, sign);
                tint(base + 1..clash.middle, theme.muted_foreground.alpha(0.08));
            }
            tint(clash.middle..clash.middle + 1, sign);
            tint(clash.middle + 1..clash.end, theirs);
            tint(clash.end..clash.end + 1, sign);
            let back = solid(theme, theme.muted_foreground.alpha(0.07));
            zones.push(Zone {
                key: format!("clash {at}"),
                line: clash.start,
                height: Height::Fixed(30.0),
                back: Some(back),
                stamp: 0,
                element: shown(self.clash_ways(path, clash, (at, count)).background(back)),
            });
        }
        (between, zones)
    }

    /// What can be done with one of them.
    fn clash_ways(&self, path: &str, clash: &Clash, (at, count): (usize, usize)) -> Element {
        let theme = &self.theme;
        let quiet = theme.muted_foreground;
        let way = |title: &'static str, side: Side| {
            let own = path.to_owned();
            row([words(title, 12.0, theme.foreground).medium()])
                .name(format!("{title} {}", at + 1))
                .height(22.0)
                .pad_x(8.0)
                .radius(5.0)
                .border(theme.border)
                .background(theme.background)
                .hover(theme.accent)
                .on_click(on(move |desk| desk.settle_clash(&own, at, side)))
        };
        let (ours, theirs) = &clash.names;
        let between =
            [ours.as_str(), theirs.as_str()].map(|it| if it.is_empty() { "?" } else { it });
        row([
            words(format!("{}/{count}", at + 1), 11.5, quiet).name("clash"),
            way(self.say("用当前的", "Take Ours"), Side::Ours),
            way(self.say("用合进来的", "Take Theirs"), Side::Theirs),
            way(self.say("两边都要", "Keep Both"), Side::Both),
            words(between.join(" ⟷ "), 11.5, quiet).grow(),
        ])
        .gap(6.0)
        .pad(0.0, 10.0, 0.0, 14.0)
    }

    /// Puts what one side has, or both, where a conflict was. It can be taken back.
    fn settle_clash(&mut self, path: &str, at: usize, side: Side) {
        self.settle_clashes(path, side, |it| it == at);
    }

    fn settle_clashes(&mut self, path: &str, side: Side, fits: impl Fn(usize) -> bool) {
        let Some(document) = self.document(path).filter(|it| it.can_be_changed()) else {
            return;
        };
        let (Some(editor), Some(text)) = (document.editor().cloned(), document.text()) else {
            return;
        };
        // The text may have changed since they were counted.
        let all = clashes(&text);
        let chosen = all.into_iter().enumerate();
        let chosen: Vec<Clash> = chosen.filter(|it| fits(it.0)).map(|it| it.1).collect();
        let new = settling(&text, &chosen, side);
        if new.is_empty() {
            return;
        }
        editor.replace(&new);
        if let Some(document) = self.document_mut(path) {
            document.count_clashes();
        }
    }

    /// Goes to the next conflict. False when there is none.
    pub(super) fn step_clash(&mut self, path: &str, by: isize) -> bool {
        let Some(document) = self.document(path).filter(|it| !it.clashes.is_empty()) else {
            return false;
        };
        let Some(editor) = document.editor() else {
            return false;
        };
        let here = editor.caret().line;
        let starts: Vec<usize> = document.clashes.iter().map(|it| it.start + 1).collect();
        let next = if by > 0 {
            starts.iter().find(|it| **it > here).or(starts.first())
        } else {
            let mut before = starts.iter().rev();
            before.find(|it| **it < here).or(starts.last())
        };
        if let Some(line) = next {
            editor.go_to(Spot {
                line: *line,
                column: 1,
                length: 0,
            });
        }
        true
    }

    /// Says that a file has conflicts, and leads through them.
    pub(super) fn clash_bar(&self, document: &Document) -> Option<Element> {
        let theme = &self.theme;
        let home = self.repo_around(&document.home, &document.path);
        let inside = home.inside(&document.path)?;
        let change = self.repo(&home)?.conflicts().find(|it| it.path == inside)?;
        if let Some(asked) = self.missing_side(&home, change) {
            return Some(asked);
        }
        let left = document.clashes.len();
        match document.content {
            // Nobody knows yet what is in it.
            Content::Waiting => return None,
            Content::Text(_) | Content::Editor(_) if left > 0 || document.had_clashes => {}
            _ => return Some(self.whole_sides(&home, change, document.is_text())),
        }
        let said = match (left, self.chinese) {
            (0, true) => "没有剩下的冲突了".to_owned(),
            (0, false) => "No conflicts are left".to_owned(),
            (_, true) => format!("还有 {left} 处冲突"),
            (1, false) => "1 conflict is left".to_owned(),
            (_, false) => format!("{left} conflicts are left"),
        };
        let path = || document.path.clone();
        let mut parts = vec![
            icon(
                if left > 0 {
                    "exclamationmark.triangle"
                } else {
                    "checkmark.circle"
                },
                13.0,
                if left > 0 {
                    theme.warning
                } else {
                    theme.success
                },
            ),
            words(said, 12.5, theme.foreground).grow(),
        ];
        if left > 0 {
            for (sign, hint, by) in [
                (
                    "chevron.up",
                    self.say("上一处冲突", "Previous conflict"),
                    -1,
                ),
                ("chevron.down", self.say("下一处冲突", "Next conflict"), 1),
            ] {
                let own = path();
                parts.push(self.small_symbol(sign, hint, move |desk| {
                    desk.step_clash(&own, by);
                }));
            }
            for (title, side) in [
                (self.say("全用当前的", "All Ours"), Side::Ours),
                (self.say("全用合进来的", "All Theirs"), Side::Theirs),
            ] {
                let own = path();
                let act = on(move |desk: &mut Self| desk.settle_clashes(&own, side, |_| true));
                parts.push(button(theme, title, Kind::Secondary, act).height(24.0));
            }
        } else {
            let (own, change) = (home.clone(), change.clone());
            let act = on(move |desk: &mut Self| {
                desk.stage(&own, std::slice::from_ref(&change), true);
            });
            let title = self.say("保存并标为已解决", "Save and Mark as Resolved");
            parts.push(button(theme, title, Kind::Primary, act).height(24.0));
        }
        let color = if left > 0 {
            theme.warning
        } else {
            theme.success
        };
        Some(
            row(parts)
                .key("clashes")
                .name("clashes")
                .gap(8.0)
                .pad(5.0, 10.0, 5.0, 14.0)
                .background(color.alpha(0.1)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str =
        "a\n<<<<<<< HEAD\n你😀\n||||||| base\nold\n=======\nnew\nlines\n>>>>>>> main\nb\n\
                        <<<<<<< HEAD\n=======\nonly\n>>>>>>> main\n";

    #[test]
    fn finds_conflicts() {
        let all = clashes(TEXT);
        assert_eq!(all.len(), 2);
        let first = &all[0];
        assert_eq!(
            (first.start, first.base, first.middle, first.end),
            (1, Some(3), 5, 8)
        );
        assert_eq!(first.names, ("HEAD".into(), "main".into()));
        assert_eq!((all[1].start, all[1].base), (10, None));
        // One that never ends is none, and neither is a line below a title.
        assert!(clashes("<<<<<<< HEAD\na\n=======\nb\n").is_empty());
        assert!(clashes("Title\n=======\ntext\n>>>>>>> x\n").is_empty());
        // What both began with can have had conflicts itself, whose signs are longer.
        let nested = "<<<<<<< a\n||||||| base\n<<<<<<<<< x\n=========\n2\n>>>>>>>>> y\n=======\nz\n>>>>>>> b\n";
        let nested = clashes(nested);
        let first = &nested[0];
        assert_eq!((nested.len(), first.start, first.base), (1, 0, Some(1)));
        assert_eq!((first.middle, first.end), (6, 8));
    }

    #[test]
    fn settles_them() {
        let made = |some: &[Clash], side: Side| {
            let mut units: Vec<u16> = TEXT.encode_utf16().collect();
            for (place, text) in settling(TEXT, some, side).into_iter().rev() {
                units.splice(place, text.encode_utf16());
            }
            String::from_utf16(&units).unwrap()
        };
        let all = clashes(TEXT);
        assert_eq!(made(&all, Side::Ours), "a\n你😀\nb\n");
        assert_eq!(made(&all, Side::Theirs), "a\nnew\nlines\nb\nonly\n");
        assert_eq!(made(&all, Side::Both), "a\n你😀\nnew\nlines\nb\nonly\n");
        // The others stay as they are.
        let one = made(&all[1..], Side::Theirs);
        assert!(
            one.starts_with("a\n<<<<<<< HEAD\n你😀\n") && one.ends_with(">>>>>>> main\nb\nonly\n")
        );
    }
}
