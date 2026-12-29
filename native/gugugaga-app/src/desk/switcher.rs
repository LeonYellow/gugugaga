//! Goes through the tabs of a workspace for as long as a key is held down, the way the system goes
//! through programs. Letting go of it shows the chosen one.

use gugugaga_kit::element::*;

use super::keys::Chord;
use super::parts::*;
use super::room::kind_sign;
use super::Desk;

const WIDTH: f64 = 420.0;
const ROW: f64 = 34.0;
const HIGHEST: f64 = 12.0 * ROW;

pub struct Switching {
    /// Each with the group it is in.
    tabs: Vec<(String, String)>,
    at: usize,
    /// What it was opened with, which goes on to the next one.
    chord: Chord,
}

/// Whether what holds the list open was let go.
fn is_let_go(opened: &Chord, held: &Chord) -> bool {
    let gone = |before: bool, now: bool| before && !now;
    gone(opened.control, held.control)
        || gone(opened.command, held.command)
        || gone(opened.option, held.option)
}

/// Those the user was in come first, the latest before the others, and then the rest as they stand.
fn by_use(all: Vec<(String, String)>, visits: &[String]) -> Vec<(String, String)> {
    let mut all = all;
    let place = |tab: &String| visits.iter().position(|it| it == tab);
    all.sort_by_key(|it| place(&it.1).unwrap_or(usize::MAX));
    all
}

impl Desk {
    /// Opens the list at the next tab, or goes there at once when nothing would close it again.
    pub(super) fn begin_switching(&mut self, chord: &Chord) {
        let Some((shown, _)) = self.current_pane() else {
            return;
        };
        if !(chord.control || chord.command || chord.option) {
            return self.last_used_tab();
        }
        let Some(workspace) = self.workspace.as_deref() else {
            return;
        };
        let Some(room) = self.rooms.get(workspace) else {
            return;
        };
        let group = self
            .current_group(workspace)
            .or_else(|| room.groups.first().map(|it| it.0.clone()))
            .unwrap_or_default();
        let mut tabs: Vec<(String, String)> = room
            .tabs_of(&group)
            .iter()
            .map(|tab| (group.clone(), tab.clone()))
            .collect();
        if self.settings["ctrlTabOrderMode"] != "sequential" {
            tabs = by_use(tabs, &self.tab_visits);
        }
        if tabs.len() < 2 {
            return;
        }
        let at = tabs.iter().position(|it| it.1 == shown).unwrap_or(0);
        let mut chord = chord.clone();
        let back = std::mem::take(&mut chord.shift);
        self.switching = Some(Switching { tabs, at, chord });
        self.step_switching(if back { -1 } else { 1 });
    }

    fn step_switching(&mut self, by: isize) {
        if let Some(own) = &mut self.switching {
            let count = own.tabs.len() as isize;
            own.at = (own.at as isize + by).rem_euclid(count) as usize;
        }
    }

    /// Shows the chosen tab.
    pub(super) fn finish_switching(&mut self) {
        let Some(own) = self.switching.take() else {
            return;
        };
        if let Some((group, tab)) = own.tabs.get(own.at) {
            self.show_tab(group, tab);
        }
    }

    /// A key while the list is open. What does not belong to it closes it.
    pub(super) fn switch_by_key(&mut self, chord: &Chord) -> bool {
        let Some(own) = &self.switching else {
            return false;
        };
        let plain = Chord {
            shift: false,
            ..chord.clone()
        };
        let step = match chord.key.as_str() {
            _ if plain == own.chord => Some(if chord.shift { -1 } else { 1 }),
            "ArrowDown" => Some(1),
            "ArrowUp" => Some(-1),
            _ => None,
        };
        match (step, chord.key.as_str()) {
            (Some(by), _) => super::enter(move |desk| desk.step_switching(by)),
            (_, "Enter") => super::enter(Self::finish_switching),
            (_, "Escape") => super::enter(|desk| desk.switching = None),
            _ => {
                super::enter(|desk| desk.switching = None);
                return false;
            }
        }
        true
    }

    /// Keys were let go, of which `held` are the ones that still are down.
    pub(super) fn keys_let_go(&mut self, held: &Chord) {
        let own = self.switching.as_ref();
        if own.is_some_and(|it| is_let_go(&it.chord, held)) {
            self.finish_switching();
        }
    }

    pub(super) fn switcher_layer(&self) -> Option<Element> {
        let theme = &self.theme;
        let own = self.switching.as_ref()?;
        let room = self.rooms.get(self.workspace.as_ref()?)?;
        let one = |(at, (_, id)): (usize, &(String, String))| {
            let tab = room.tabs.get(id)?;
            let is_it = at == own.at;
            let title = self.tab_title(tab);
            let mut parts = vec![
                self.tab_sign(tab, 14.0, kind_sign(&tab.kind)),
                words(&title, 13.0, theme.foreground).grow(),
            ];
            if self.is_unsaved(tab) {
                parts.push(icon("circle.fill", 6.0, theme.foreground));
            }
            if tab.kind == "editor" {
                let about = tab.entity.rsplit('/').nth(1).unwrap_or_default();
                parts.push(words(about, 11.5, theme.muted_foreground));
            }
            let name = if is_it { "chosen tab" } else { "other tab" };
            let choose = on(move |desk: &mut Self| {
                if let Some(own) = &mut desk.switching {
                    own.at = at;
                }
                desk.finish_switching();
            });
            Some(
                row(parts)
                    .key(format!("switch-{id}"))
                    .name(format!("{name} {title}"))
                    .gap(9.0)
                    .height(ROW)
                    .pad_x(10.0)
                    .radius(7.0)
                    .background_if(is_it, theme.accent)
                    .hover(theme.accent.alpha(0.6))
                    .on_click(choose),
            )
        };
        let rows: Vec<Element> = own.tabs.iter().enumerate().filter_map(one).collect();
        let chosen = own.tabs.get(own.at).map(|it| format!("switch-{}", it.1));
        let head = row([words(
            self.say("切换选项卡", "Switch Tab"),
            11.5,
            theme.muted_foreground,
        )
        .medium()])
        .pad(4.0, 10.0, 4.0, 10.0);
        let panel = column([head, scroll(rows).reveals(chosen).up_to(HIGHEST)])
            .name("switcher")
            .width(WIDTH)
            .padding(6.0)
            .radius(14.0)
            .border(theme.border)
            .background(theme.popover)
            .shadow();
        let away = on(|desk: &mut Self| desk.switching = None);
        let layer = column([row([panel]).justify(Align::Center)])
            .justify(Align::Center)
            .key("switcher")
            .cover();
        Some(layer.on_click(away))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_by_use_and_waits_for_its_key() {
        let all = ["a", "b", "c", "d"].map(|it| ("g".to_owned(), it.to_owned()));
        let sorted = by_use(all.to_vec(), &["c".into(), "gone".into(), "a".into()]);
        let names: Vec<&str> = sorted.iter().map(|it| it.1.as_str()).collect();
        assert_eq!(names, ["c", "a", "b", "d"]);
        let opened = Chord::read("Ctrl+Tab").unwrap();
        let held = |keys: &str| Chord::read(keys).unwrap();
        assert!(is_let_go(&opened, &held("Shift+A")));
        assert!(!is_let_go(&opened, &held("Ctrl+Shift+A")));
    }
}
