//! Several things in a list that were picked to do something with all of them.

use gugugaga_kit::element::Click;

#[derive(Default)]
pub struct Picks {
    all: Vec<String>,
    /// Where a range begins.
    from: Option<String>,
    /// Something was picked, and not only gone to.
    pub any: bool,
}

impl Picks {
    /// Takes a click on one of those that are `shown`. False for a plain one, which goes there and
    /// picks nothing. A choice of several begins with where the user is `now`.
    pub fn take(&mut self, click: Click, id: &str, shown: &[String], now: Option<&str>) -> bool {
        if !click.shift && !click.command {
            self.clear();
            self.from = Some(id.to_owned());
            return false;
        }
        let at = |id: &str| shown.iter().position(|it| it == id);
        let now = now.filter(|it| at(it).is_some());
        let from = self.from.as_deref().and_then(at);
        let from = from.or_else(|| now.and_then(at)).or_else(|| at(id));
        if click.shift {
            let (Some(from), Some(to)) = (from, at(id)) else {
                return true;
            };
            self.all = shown[from.min(to)..=from.max(to)].to_vec();
            self.from = Some(shown[from].clone());
            self.any = true;
            return true;
        }
        if !self.any {
            self.all.clear();
            self.all.extend(now.map(Into::into));
        }
        match self.all.iter().position(|it| it == id) {
            Some(at) => drop(self.all.remove(at)),
            None => self.all.push(id.to_owned()),
        }
        self.from = Some(id.to_owned());
        self.any = !self.all.is_empty();
        true
    }

    pub fn has(&self, id: &str) -> bool {
        self.any && self.all.iter().any(|it| it == id)
    }

    pub fn all(&self) -> &[String] {
        if self.any {
            &self.all
        } else {
            &[]
        }
    }

    pub fn clear(&mut self) {
        self.all.clear();
        (self.from, self.any) = (None, false);
    }

    /// Forgets what is gone.
    pub fn retain(&mut self, is_there: impl Fn(&str) -> bool) {
        self.all.retain(|it| is_there(it));
        self.any = self.any && !self.all.is_empty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_one_after_the_other_or_a_range() {
        let shown: Vec<String> = ["a", "b", "c", "d"].map(Into::into).into();
        let plain = Click::default();
        let command = Click {
            command: true,
            ..plain
        };
        let shift = Click {
            shift: true,
            ..plain
        };
        let mut picks = Picks::default();
        assert!(!picks.take(plain, "b", &shown, None));
        assert!(picks.all().is_empty());
        // Where the user is belongs to it, and can be taken out again.
        assert!(picks.take(command, "d", &shown, Some("b")));
        assert_eq!(picks.all(), ["b", "d"]);
        picks.take(command, "b", &shown, Some("b"));
        assert_eq!(picks.all(), ["d"]);
        picks.take(command, "d", &shown, Some("b"));
        assert!(!picks.any);
        // From the last one on, in either direction.
        picks.take(plain, "c", &shown, None);
        picks.take(shift, "a", &shown, Some("c"));
        assert_eq!(picks.all(), ["a", "b", "c"]);
        picks.take(shift, "d", &shown, Some("c"));
        assert_eq!(picks.all(), ["c", "d"]);
        picks.retain(|it| it == "d");
        assert!(picks.has("d") && !picks.has("c"));
        // What is not in sight begins no range.
        picks.clear();
        picks.take(shift, "b", &shown, Some("gone"));
        assert_eq!(picks.all(), ["b"]);
    }
}
