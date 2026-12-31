//! How large things are shown: the text of what has the keyboard, or else the whole interface.

use gugugaga_kit::element::*;
use serde_json::{json, Value};
use std::time::Duration;

use super::editor::LETTERS;
use super::parts::*;
use super::sidebar::HEADER;
use super::{Desk, Mode};

/// Each whole level is this much larger than the one before, as in a browser.
const BASE: f64 = 1.2;
const STEP: f64 = 0.5;
const LEAST: f64 = -3.0;
const MOST: f64 = 5.0;
/// Files can have letters this many points smaller or larger than the settings say.
const LETTERS_LEAST: f64 = -6.0;
const LETTERS_MOST: f64 = 18.0;
/// Room for the window's own buttons, which always have the same size.
const LIGHTS: f64 = 78.0;
/// How long it is said how large something is now.
const SAID: Duration = Duration::from_millis(1500);

#[derive(Default)]
pub struct Zoom {
    level: f64,
    letters: f64,
    /// What it says in the middle of the window, and the number of that.
    said: Option<String>,
    times: u64,
}

fn by(level: f64) -> f64 {
    BASE.powf(level)
}

fn percent(share: f64) -> i64 {
    (share * 100.0).round() as i64
}

/// A step further, or back to the beginning.
fn step(from: f64, direction: &str, size: f64, least: f64, most: f64) -> f64 {
    match direction {
        "in" => (from + size).clamp(least, most),
        "out" => (from - size).clamp(least, most),
        _ => 0.0,
    }
}

impl Zoom {
    pub fn restore(&mut self, ui: &Value) {
        let number = |name: &str| ui[name].as_f64().filter(|it| it.is_finite());
        self.level = number("uiZoomLevel").unwrap_or(0.0).clamp(LEAST, MOST);
        let letters = number("editorFontZoomLevel").unwrap_or(0.0);
        self.letters = letters.clamp(LETTERS_LEAST, LETTERS_MOST);
    }

    /// How many times as large as usual everything is.
    pub fn by(&self) -> f64 {
        by(self.level)
    }
}

/// What gets larger or smaller.
enum Part {
    Chat,
    Terminal(String),
    Files,
    Everything,
}

impl Desk {
    /// Gives everything its room in a window of this size, at the size it is shown.
    pub(super) fn fit_window(&mut self) {
        let by = self.zoom.by();
        self.size = self.tree.zoom(by);
        // The window's own buttons stay in the middle of the first row.
        let down = (12.0 + (HEADER * by - HEADER) / 2.0).max(3.0);
        gugugaga_kit::chrome::place_buttons(&self.window, 16.0, down);
    }

    /// The room the window's own buttons take.
    pub(super) fn lights(&self) -> f64 {
        if cfg!(windows) {
            0.0
        } else {
            LIGHTS / self.zoom.by()
        }
    }

    /// The size of the letters in files.
    pub(super) fn letters(&self) -> f64 {
        let usual = self.settings["editorFontSize"].as_f64();
        (usual.unwrap_or(LETTERS) + self.zoom.letters).clamp(8.0, 32.0)
    }

    /// What ⌘+ means: whatever has the keyboard, if that has letters of its own.
    fn zoomed_part(&self) -> Part {
        let as_terminal = self.settings["nativeChatAppearance"]["matchTerminalInterface"] == true;
        if self.mode == Mode::Chat {
            return if !as_terminal {
                Part::Chat
            } else {
                Part::Everything
            };
        }
        if self.mode != Mode::Workspace {
            return Part::Everything;
        }
        let leaf = self.current_pane().and_then(|it| it.1);
        if let Some(leaf) = leaf.filter(|_| self.terminal_has_keyboard()) {
            return Part::Terminal(leaf);
        }
        if self.current_document().is_some() || self.current_comparison().is_some() {
            return Part::Files;
        }
        let is_chat = self.current_chat().is_some() || self.can_read_pane();
        if is_chat && !as_terminal && self.tree.has_keyboard("room") {
            return Part::Chat;
        }
        Part::Everything
    }

    /// Makes something larger or smaller, and says how large it is then.
    pub(super) fn zoom(&mut self, direction: &str) {
        match self.zoomed_part() {
            Part::Chat => self.zoom_chat(direction),
            Part::Terminal(leaf) => {
                let by = match direction {
                    "in" => Some(1.0),
                    "out" => Some(-1.0),
                    _ => None,
                };
                let share = self.terminals.zoom(&leaf, by);
                self.say_size(("终端", "Terminal"), percent(share));
            }
            Part::Files => {
                let now = self.zoom.letters;
                self.zoom.letters = step(now, direction, 1.0, LETTERS_LEAST, LETTERS_MOST);
                let level = self.zoom.letters;
                self.client
                    .tell("ui:set", json!({ "editorFontZoomLevel": level }));
                self.restyle_documents();
                self.arrange_comparisons();
                let usual = self.settings["editorFontSize"].as_f64();
                let share = self.letters() / usual.unwrap_or(LETTERS).max(1.0);
                self.say_size(("编辑器", "Editor"), percent(share));
            }
            Part::Everything => self.zoom_everything(direction),
        }
    }

    pub(super) fn zoom_everything(&mut self, direction: &str) {
        self.zoom.level = step(self.zoom.level, direction, STEP, LEAST, MOST);
        let level = self.zoom.level;
        self.client.tell("ui:set", json!({ "uiZoomLevel": level }));
        self.fit_window();
        // Letters on a grid stand on whole dots of the screen, which are others now.
        self.terminals.draw_anew();
        self.say_size(("界面", "Interface"), percent(self.zoom.by()));
    }

    fn say_size(&mut self, what: (&'static str, &'static str), percent: i64) {
        self.zoom.said = Some(format!("{} {percent}%", self.say(what.0, what.1)));
        self.zoom.times += 1;
        let own = self.zoom.times;
        self.later(SAID, move |desk| {
            if desk.zoom.times == own {
                desk.zoom.said = None;
            } else {
                desk.unchanged = true;
            }
        });
    }

    pub(super) fn zoom_layer(&self) -> Option<Element> {
        let theme = &self.theme;
        let said = self.zoom.said.as_ref()?;
        let shown = row([
            icon("magnifyingglass", 14.0, theme.muted_foreground),
            words(said, 13.5, theme.foreground).semibold(),
        ])
        .name("zoom")
        .gap(9.0)
        .pad(9.0, 18.0, 9.0, 16.0)
        .radius(19.0)
        .border(theme.border)
        .background(theme.popover)
        .shadow();
        let layer = row([shown]).justify(Align::Center).lets_through();
        Some(layer.key("zoom layer"))
    }

    /// How large everything is, in the settings.
    pub(super) fn zoom_row(&self) -> Element {
        let theme = &self.theme;
        let level = self.zoom.level;
        let turn = |sign: &str, hint: &str, direction: &'static str, ends: bool| {
            let act = on(move |desk: &mut Self| desk.zoom_everything(direction));
            symbol(theme, sign, hint, act).opacity(if ends { 0.35 } else { 1.0 })
        };
        let said = format!("{}%", percent(self.zoom.by()));
        let mut controls = vec![
            turn(
                "minus",
                self.say("缩小界面", "Smaller"),
                "out",
                level <= LEAST,
            ),
            row([words(said, 12.5, theme.foreground)])
                .name("interface size")
                .justify(Align::Center)
                .width(48.0),
            turn("plus", self.say("放大界面", "Larger"), "in", level >= MOST),
        ];
        if level != 0.0 {
            let again = self.say("重置", "Reset");
            let act = on(|desk: &mut Self| desk.zoom_everything("reset"));
            controls.push(button(theme, again, Kind::Secondary, act).height(26.0));
        }
        self.settings_row(
            self.say("界面大小", "Interface Size"),
            if cfg!(windows) {
                self.say(
                    "Ctrl++ 和 Ctrl+- 也能调。正在终端、聊天或文件里打字时，它们只改那里的字号",
                    "Also Ctrl++ and Ctrl+-. While you type in a terminal, a chat or a file, they change only the text there",
                )
            } else {
                self.say(
                    "⌘+ 和 ⌘- 也能调。正在终端、聊天或文件里打字时，它们只改那里的字号",
                    "Also ⌘+ and ⌘-. While you type in a terminal, a chat or a file, they change only the text there",
                )
            },
            vec![row(controls).gap(4.0)],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_in_steps_between_its_ends() {
        let go = |from: f64, direction: &str| step(from, direction, STEP, LEAST, MOST);
        assert_eq!((go(0.0, "in"), go(0.0, "out")), (0.5, -0.5));
        assert_eq!(
            (go(5.0, "in"), go(-3.0, "out"), go(4.0, "reset")),
            (5.0, -3.0, 0.0)
        );
        let told = [-3.0, 0.0, 0.5, 1.0, 5.0].map(|it| percent(by(it)));
        assert_eq!(told, [58, 100, 110, 120, 249]);
        let mut zoom = Zoom::default();
        zoom.restore(&json!({ "uiZoomLevel": 99, "editorFontZoomLevel": "?" }));
        assert_eq!((zoom.level, zoom.letters), (MOST, 0.0));
    }
}
