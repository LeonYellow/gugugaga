//! Walking through the sidebar with the keyboard, and the quick way back to its top.

use gugugaga_kit::element::*;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::desk::keys::Chord;
use crate::desk::parts::*;
use crate::desk::Desk;

/// While a key is held down only the mark moves. The workspace opens once it rests.
const REST: Duration = Duration::from_millis(140);
/// Whoever scrolls up this far within this time wants to get to the top.
const HASTE: Duration = Duration::from_millis(480);
const FAR: f64 = 600.0;
/// This close to the top nobody needs help, and after this long it is not wanted any more.
const CLOSE: f64 = 56.0;
const ENOUGH: f64 = 280.0;
const SHOWN: Duration = Duration::from_millis(2600);

#[derive(Default)]
pub struct Walk {
    /// The list has the keyboard.
    pub has_keys: bool,
    /// The workspace the mark is on, until it is opened.
    marked: Option<String>,
    steps: u64,
    /// Where the list was, lately.
    climb: VecDeque<(Instant, f64)>,
    /// The way to the top is shown, and where the list was then.
    way_up: Option<(u64, f64)>,
    /// With this step the list goes to its top.
    pub to_top: u64,
}

impl Walk {
    pub fn marked(&self) -> Option<&str> {
        self.marked.as_deref()
    }

    pub fn leave(&mut self) {
        (self.has_keys, self.marked) = (false, None);
    }

    /// Notes where the list is now, and whether that is a hasty way up.
    fn note(&mut self, now: Instant, top: f64) -> bool {
        // Down again is something else.
        if self.climb.back().is_some_and(|it| it.1 < top) {
            self.climb.clear();
        }
        self.climb.push_back((now, top));
        while self.climb.front().is_some_and(|it| now - it.0 > HASTE) {
            self.climb.pop_front();
        }
        let from = self.climb.front().map_or(top, |it| it.1);
        self.climb.len() >= 3 && from - top >= FAR && top > ENOUGH
    }
}

impl Desk {
    /// Gives the keyboard to the list of workspaces.
    pub(in crate::desk) fn focus_worktree_list(&mut self) {
        self.side.prefer_panel = false;
        (self.sidebar_hidden, self.inbox.open) = (false, false);
        self.side.has_keys = false;
        self.walk.has_keys = true;
        self.focus_wanted = None;
        self.revealed += 1;
        self.window.clear_focus();
    }

    /// Whether the list still has the keyboard. It has not once somebody clicked elsewhere.
    pub(in crate::desk) fn walks(&mut self, is_free: bool) -> bool {
        if !is_free || self.sidebar_span() == 0.0 || self.inbox.open {
            self.walk.leave();
        }
        self.walk.has_keys
    }

    /// What a key does in the list, if anything.
    pub(in crate::desk) fn take_walk_key(&mut self, chord: &Chord) -> bool {
        if !self.walk.has_keys || self.is_covered() {
            return false;
        }
        match chord.key.as_str() {
            "ArrowDown" => crate::desk::enter(|desk| desk.walk_by(1)),
            "ArrowUp" => crate::desk::enter(|desk| desk.walk_by(-1)),
            "Enter" | "NumpadEnter" => crate::desk::enter(|desk| {
                let marked = desk.walk.marked.take();
                desk.walk.leave();
                match marked {
                    Some(marked) => desk.go_to(&marked),
                    None => desk.want_keys(),
                }
            }),
            "Escape" => crate::desk::enter(|desk| {
                desk.walk.leave();
                desk.want_keys();
            }),
            _ => return false,
        }
        true
    }

    fn walk_by(&mut self, by: isize) {
        let all = self.shown_spaces();
        if all.is_empty() {
            return;
        }
        let from = self.walk.marked.as_ref().or(self.workspace.as_ref());
        let from = from.and_then(|own| all.iter().position(|it| it == own));
        let count = all.len() as isize;
        let next = match from {
            Some(from) => (from as isize + by).rem_euclid(count),
            None if by > 0 => 0,
            None => count - 1,
        };
        let next = all[next as usize].to_owned();
        self.walk.steps += 1;
        self.revealed += 1;
        self.walk.marked = Some(next.clone());
        let (step, was) = (self.walk.steps, self.workspace.clone());
        self.later(REST, move |desk| {
            // Something else was opened, or the key is still held down.
            if desk.walk.steps != step || !desk.walk.has_keys || desk.workspace != was {
                desk.unchanged = true;
                return;
            }
            desk.go_to(&next);
            // The list keeps the keyboard, so that the next step can follow, also when a first
            // terminal is opened there.
            desk.wanted_quietly = desk.wanted.is_some();
            desk.walk.has_keys = true;
            desk.walk.marked = None;
            desk.focus_wanted = None;
            desk.window.clear_focus();
        });
    }

    // ---- to the top ----

    /// The list was scrolled.
    pub(super) fn list_moved(&mut self) {
        self.leave_peek();
        let top = self
            .sidebar_place
            .borrow()
            .as_ref()
            .map_or(0.0, |it| it.top);
        let is_hasty = self.walk.note(Instant::now(), top);
        if let Some((_, since)) = self.walk.way_up {
            if top <= CLOSE || top > since + 48.0 {
                self.walk.way_up = None;
                self.unchanged = false;
            }
            return;
        }
        if is_hasty {
            self.walk.steps += 1;
            let step = self.walk.steps;
            self.walk.way_up = Some((step, top));
            self.unchanged = false;
            self.later(SHOWN, move |desk| {
                let is_this = desk.walk.way_up.is_some_and(|it| it.0 == step);
                if is_this {
                    desk.walk.way_up = None;
                } else {
                    desk.unchanged = true;
                }
            });
        }
    }

    /// Lies over the top of the list for whoever is on the way there.
    pub(super) fn way_up(&self) -> Option<Element> {
        self.walk.way_up?;
        let theme = &self.theme;
        let title = self.say("回到顶部", "Back to the Top");
        let go = on(|desk: &mut Self| {
            desk.walk.way_up = None;
            desk.walk.climb.clear();
            desk.revealed += 1;
            desk.walk.to_top = desk.revealed;
        });
        const SIZE: f64 = 30.0;
        let left = (self.sidebar_width - SIZE) / 2.0;
        let shown = row([icon("arrow.up", 13.0, theme.foreground)])
            .name(title)
            .hint(title)
            .justify(Align::Center)
            .size(SIZE, SIZE)
            .radius(SIZE / 2.0)
            .border(theme.border)
            .background(theme.popover)
            .shadow()
            .on_click(go);
        Some(shown.place(Some(8.0), None, None, Some(left)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_haste_from_reading() {
        let began = Instant::now();
        let at = |ms: u64| began + Duration::from_millis(ms);
        let mut walk = Walk::default();
        assert!(!walk.note(at(0), 2000.0));
        assert!(!walk.note(at(100), 1700.0));
        assert!(walk.note(at(200), 1300.0));
        // The same way, but slowly.
        let mut walk = Walk::default();
        for step in 0..8 {
            assert!(!walk.note(at(step * 300), 2000.0 - step as f64 * 100.0));
        }
        // Down again first, and then nearly there already.
        let mut walk = Walk::default();
        let moves = [
            (0, 900.0),
            (50, 1200.0),
            (100, 1100.0),
            (150, 700.0),
            (200, 100.0),
        ];
        for (ms, top) in moves {
            assert!(!walk.note(at(ms), top), "{top}");
        }
    }
}
