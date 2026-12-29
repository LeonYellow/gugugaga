//! Which lines run beside a list of commits: one for each commit that is still to come.

use gugugaga_kit::element::Stroke;
use gugugaga_kit::theme::Rgba;

/// How far lines are apart, and how high a row is.
pub const APART: f64 = 12.0;
pub const HIGH: f64 = 26.0;

/// A line that leads down to a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Lane {
    to: String,
    color: usize,
}

/// The lines beside one commit, by how many of them are further to the left.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    /// Where the commit is.
    at: usize,
    color: usize,
    /// Lines that pass by: where they come from, and where they go.
    past: Vec<(usize, usize, usize)>,
    /// Lines that end here, and those that begin here, to one side.
    ends: Vec<(usize, usize)>,
    begins: Vec<(usize, usize)>,
    /// It follows something that is listed above, and something came before it.
    has_above: bool,
    has_below: bool,
    pub is_head: bool,
    pub is_merge: bool,
}

/// What is still to come after the commits so far.
#[derive(Default)]
pub struct Lanes {
    open: Vec<Lane>,
    next: usize,
    pub widest: usize,
}

impl Lanes {
    /// The next colour. The first of them belongs to the branch that is checked out.
    fn color(&mut self) -> usize {
        self.next += 1;
        self.next
    }

    /// Goes on with a commit. The line of the one that is checked out has a colour of its own.
    pub fn add(&mut self, id: &str, parents: &[String], is_head: bool) -> Row {
        let before = std::mem::take(&mut self.open);
        let known = before.iter().position(|it| it.to == id);
        let at = known.unwrap_or(before.len());
        let color = match known {
            _ if is_head => 0,
            Some(at) => before[at].color,
            None => self.color(),
        };
        let mut row = Row {
            at,
            color,
            has_above: known.is_some(),
            has_below: !parents.is_empty(),
            is_head,
            is_merge: parents.len() > 1,
            ..Row::default()
        };
        let first = parents.first().map(|to| Lane {
            to: to.clone(),
            color,
        });
        let mut after: Vec<Lane> = Vec::new();
        for (from, lane) in before.iter().enumerate() {
            if lane.to != id {
                row.past.push((from, after.len(), lane.color));
                after.push(lane.clone());
            } else if from == at {
                after.extend(first.clone());
            } else {
                row.ends.push((from, lane.color));
            }
        }
        if known.is_none() {
            after.extend(first);
        }
        for parent in parents.iter().skip(1) {
            // Another line may lead there already.
            let known = after.iter().position(|it| it.to == *parent);
            let place = known.unwrap_or_else(|| {
                let color = self.color();
                after.push(Lane {
                    to: parent.clone(),
                    color,
                });
                after.len() - 1
            });
            row.begins.push((place, after[place].color));
        }
        self.widest = self.widest.max(before.len()).max(after.len()).max(at + 1);
        self.open = after;
        row
    }
}

fn across(lane: usize) -> f64 {
    APART * (lane as f64 + 1.0)
}

impl Row {
    pub fn draw(&self, colors: &[Rgba], back: Rgba) -> Vec<Stroke> {
        const ROUND: f64 = 6.0;
        let color = |it: usize| {
            let others = colors.len() - 1;
            if it == 0 {
                colors[0]
            } else {
                colors[1 + (it - 1) % others]
            }
        };
        let line = |points: Vec<(f64, f64)>, of: usize| Stroke::Line {
            points,
            color: color(of),
            width: 1.5,
            round: ROUND,
        };
        let middle = HIGH / 2.0;
        let here = across(self.at);
        let mut all = Vec::new();
        for (from, to, of) in &self.past {
            let (from, to) = (across(*from), across(*to));
            all.push(if from == to {
                line(vec![(from, 0.0), (to, HIGH)], *of)
            } else {
                line(
                    vec![(from, 0.0), (from, middle), (to, middle), (to, HIGH)],
                    *of,
                )
            });
        }
        for (from, of) in &self.ends {
            let from = across(*from);
            all.push(line(vec![(from, 0.0), (from, middle), (here, middle)], *of));
        }
        for (to, of) in &self.begins {
            let to = across(*to);
            all.push(line(vec![(here, middle), (to, middle), (to, HIGH)], *of));
        }
        if self.has_above {
            all.push(line(vec![(here, 0.0), (here, middle)], self.color));
        }
        if self.has_below {
            all.push(line(vec![(here, middle), (here, HIGH)], self.color));
        }
        let dot = |radius: f64, color: Rgba| Stroke::Dot {
            at: (here, middle),
            radius,
            color,
        };
        let own = color(self.color);
        match (self.is_head, self.is_merge) {
            (true, _) => all.extend([dot(6.5, back), dot(5.5, own), dot(2.0, back)]),
            (false, true) => all.extend([dot(5.0, back), dot(4.5, own), dot(2.5, back)]),
            (false, false) => all.extend([dot(5.0, back), dot(3.75, own)]),
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(all: &[(&str, &[&str])], head: &str) -> (Vec<Row>, usize) {
        let mut lanes = Lanes::default();
        let one = |(id, parents): &(&str, &[&str])| {
            let parents: Vec<String> = parents.iter().map(|it| (*it).to_owned()).collect();
            lanes.add(id, &parents, *id == head)
        };
        let rows = all.iter().map(one).collect();
        (rows, lanes.widest)
    }

    #[test]
    fn keeps_one_line_for_one_branch() {
        let (rows, widest) = rows(&[("c", &["b"]), ("b", &["a"]), ("a", &[])], "c");
        assert_eq!(widest, 1);
        assert!(rows.iter().all(|it| it.at == 0 && it.past.is_empty()));
        // All of it has the colour of what is checked out.
        assert!(rows.iter().all(|it| it.color == 0));
        assert!(!rows[0].has_above && rows[0].has_below && !rows[2].has_below);
    }

    #[test]
    fn leads_around_a_merge() {
        // `m` joins `x`, which began at `a`, into `b`.
        let all: [(&str, &[&str]); 4] =
            [("m", &["b", "x"]), ("x", &["a"]), ("b", &["a"]), ("a", &[])];
        let (rows, widest) = rows(&all, "m");
        assert_eq!(widest, 2);
        assert!(rows[0].is_merge);
        assert_eq!(rows[0].begins, [(1, 1)]);
        assert_eq!((rows[1].at, &rows[1].past), (1, &vec![(0, 0, 0)]));
        assert_eq!((rows[2].at, &rows[2].past), (0, &vec![(1, 1, 1)]));
        // Both lines lead to the same one.
        assert_eq!((rows[3].at, &rows[3].ends), (0, &vec![(1, 1)]));
    }

    #[test]
    fn moves_lines_to_free_places() {
        // The first line ends, and the others come closer.
        let all: [(&str, &[&str]); 4] = [("a", &["z"]), ("b", &["y"]), ("z", &[]), ("y", &[])];
        let (rows, _) = rows(&all, "");
        assert_eq!(rows[1].at, 1);
        assert_eq!(rows[2].past, [(1, 0, 2)]);
        assert_eq!((rows[3].at, rows[3].color), (0, 2));
    }

    #[test]
    fn draws_every_line() {
        let all: [(&str, &[&str]); 2] = [("m", &["b", "x"]), ("x", &["b"])];
        let (rows, _) = rows(&all, "m");
        let color = Rgba::hex(0);
        let drawn = rows[0].draw(&[color, color], color);
        // To its first parent, to the second, and three dots.
        assert_eq!(drawn.len(), 5);
        let drawn = rows[1].draw(&[color, color], color);
        assert_eq!(drawn.len(), 1 + 2 + 2);
    }
}
