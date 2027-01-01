//! Combinations of keys, as the user's file writes them (`Mod+Shift+BracketRight`), as macOS shows
//! them (`⇧⌘]`), and as they come from the keyboard.

use gugugaga_kit::platform::Modifiers;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub command: bool,
    pub control: bool,
    pub option: bool,
    pub shift: bool,
    /// A letter or digit, or the key's name.
    pub key: String,
}

impl Chord {
    /// From what a guest web view reports when a shortcut may have been pressed.
    pub fn from_guest(value: &serde_json::Value) -> Option<Self> {
        let code = value["code"].as_str()?;
        let key = if let Some(letter) = code.strip_prefix("Key") {
            letter.to_owned()
        } else if let Some(digit) = code.strip_prefix("Digit") {
            digit.to_owned()
        } else {
            code.to_owned()
        };
        #[cfg(target_os = "windows")]
        let (command, control) = (value["control"] == true || value["meta"] == true, false);
        #[cfg(not(target_os = "windows"))]
        let (command, control) = (value["meta"] == true, value["control"] == true);
        Some(Self {
            command,
            control,
            option: value["alt"] == true,
            shift: value["shift"] == true,
            key,
        })
    }
}

/// Keys that type no letter or digit: their name, their symbol, and their number on the keyboard.
const NAMED: [(&str, &str, u16); 29] = [
    ("BracketLeft", "[", 33),
    ("BracketRight", "]", 30),
    ("Minus", "-", 27),
    ("Equal", "=", 24),
    ("Comma", ",", 43),
    ("Period", ".", 47),
    ("Slash", "/", 44),
    ("Backslash", "\\", 42),
    ("Semicolon", ";", 41),
    ("Quote", "'", 39),
    ("Backquote", "`", 50),
    ("Enter", "↩", 36),
    ("Tab", "⇥", 48),
    ("Space", "␣", 49),
    ("Backspace", "⌫", 51),
    ("Escape", "⎋", 53),
    ("Delete", "⌦", 117),
    ("Home", "↖", 115),
    ("End", "↘", 119),
    ("PageUp", "⇞", 116),
    ("PageDown", "⇟", 121),
    ("ArrowLeft", "←", 123),
    ("ArrowRight", "→", 124),
    ("ArrowDown", "↓", 125),
    ("ArrowUp", "↑", 126),
    ("NumpadAdd", "+", 69),
    ("NumpadSubtract", "-", 78),
    ("NumpadEnter", "↩", 76),
    ("Insert", "Ins", 114),
];

/// Other ways to write a key.
const ALIASES: [(&str, &str); 20] = [
    ("return", "Enter"),
    ("esc", "Escape"),
    ("spacebar", "Space"),
    ("pgup", "PageUp"),
    ("pgdn", "PageDown"),
    ("left", "ArrowLeft"),
    ("right", "ArrowRight"),
    ("up", "ArrowUp"),
    ("down", "ArrowDown"),
    ("del", "Delete"),
    ("ins", "Insert"),
    ("add", "NumpadAdd"),
    ("subtract", "NumpadSubtract"),
    ("{", "BracketLeft"),
    ("}", "BracketRight"),
    (":", "Semicolon"),
    ("\"", "Quote"),
    ("?", "Slash"),
    ("~", "Backquote"),
    ("+", "Equal"),
];

/// Letters and digits by their place, for keyboards that type other letters there.
const PLACES: [(char, u16); 36] = [
    ('A', 0),
    ('S', 1),
    ('D', 2),
    ('F', 3),
    ('H', 4),
    ('G', 5),
    ('Z', 6),
    ('X', 7),
    ('C', 8),
    ('V', 9),
    ('B', 11),
    ('Q', 12),
    ('W', 13),
    ('E', 14),
    ('R', 15),
    ('Y', 16),
    ('T', 17),
    ('1', 18),
    ('2', 19),
    ('3', 20),
    ('4', 21),
    ('6', 22),
    ('5', 23),
    ('9', 25),
    ('7', 26),
    ('8', 28),
    ('0', 29),
    ('O', 31),
    ('U', 32),
    ('I', 34),
    ('P', 35),
    ('L', 37),
    ('J', 38),
    ('K', 40),
    ('N', 45),
    ('M', 46),
];

/// The name of a key however it is written.
fn key(text: &str) -> Option<String> {
    let mut letters = text.chars();
    if let (Some(letter), None) = (letters.next(), letters.next()) {
        if letter.is_ascii_alphanumeric() {
            return Some(letter.to_ascii_uppercase().into());
        }
    }
    let lower = text.to_lowercase();
    let is_function = lower
        .strip_prefix('f')
        .and_then(|it| it.parse::<u8>().ok())
        .is_some_and(|it| (1..=24).contains(&it));
    if is_function {
        return Some(lower.to_uppercase());
    }
    let named = NAMED
        .iter()
        // Signs belong to the keys above the letters, and not to those of the number pad.
        .find(|it| it.0.eq_ignore_ascii_case(text) || (it.1 == text && it.2 < 60));
    let named = named.map(|it| it.0);
    let alias = || ALIASES.iter().find(|it| it.0 == lower).map(|it| it.1);
    named.or_else(alias).map(Into::into)
}

impl Chord {
    /// Reads what the user's file or a command's own shortcut says. None for what is no
    /// combination, such as a modifier pressed twice.
    pub fn read(text: &str) -> Option<Self> {
        let mut chord = Self {
            command: false,
            control: false,
            option: false,
            shift: false,
            key: String::new(),
        };
        let mut rest = text.trim();
        // `Mod++` is the plus key.
        let plus = rest.ends_with("++") || rest == "+";
        if plus {
            rest = &rest[..rest.len() - 1];
        }
        for part in rest.split('+').map(str::trim).filter(|it| !it.is_empty()) {
            match part.to_lowercase().as_str() {
                "mod" | "cmdorctrl" | "commandorcontrol" | "cmd" | "command" | "meta" | "⌘" => {
                    chord.command = true;
                }
                "ctrl" | "control" | "⌃" => chord.control = true,
                "alt" | "option" | "opt" | "⌥" => chord.option = true,
                "shift" | "⇧" => chord.shift = true,
                _ if !chord.key.is_empty() => return None,
                // These two are typed with Shift, whether or not that is said.
                "plus" => (chord.key, chord.shift) = ("Equal".into(), true),
                "underscore" | "_" => (chord.key, chord.shift) = ("Minus".into(), true),
                other => chord.key = key(other)?,
            }
        }
        if plus && chord.key.is_empty() {
            (chord.key, chord.shift) = ("Equal".into(), true);
        }
        (!chord.key.is_empty()).then_some(chord)
    }

    /// What was pressed: the key's number, and what it types without Command, Control and Option.
    pub fn pressed(code: u16, typed: &str, flags: Modifiers) -> Self {
        let has = |flag| flags.contains(flag);
        let special = NAMED
            .iter()
            .find(|it| it.2 == code && !it.1.is_ascii())
            .map(|it| it.0.to_owned());
        let numpad = NAMED
            .iter()
            .find(|it| it.2 == code && it.0.starts_with("Numpad"));
        let functions = [
            122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80,
            90,
        ];
        let function = functions.iter().position(|it| *it == code);
        let place = || {
            let letter = PLACES.iter().find(|it| it.1 == code).map(|it| it.0.into());
            letter.or_else(|| {
                let named = NAMED.iter().find(|it| it.2 == code);
                named.map(|it| it.0.to_owned())
            })
        };
        let key = special
            .or_else(|| numpad.map(|it| it.0.to_owned()))
            .or_else(|| function.map(|at| format!("F{}", at + 1)))
            .or_else(|| key(typed))
            .or_else(place)
            .unwrap_or_default();
        Self {
            command: has(Modifiers::COMMAND),
            control: has(Modifiers::CONTROL),
            option: has(Modifiers::OPTION),
            shift: has(Modifiers::SHIFT),
            key,
        }
        .normalize_for_platform(cfg!(windows))
    }

    /// Normalizes modifiers for the target platform. On Windows, physical `Ctrl` is the primary
    /// shortcut modifier (`command` / `Mod`), so any `control` bit folds into `command` to stay
    /// consistent with `surface.ts` and `Chord::from_guest`.
    pub fn normalize_for_platform(mut self, windows: bool) -> Self {
        if windows && self.control {
            self.command = true;
            self.control = false;
        }
        self
    }

    /// The same with another key.
    pub fn with(&self, key: &str) -> Self {
        Self {
            key: key.into(),
            ..self.clone()
        }
    }

    pub fn is_plain(&self) -> bool {
        !self.command && !self.control && !self.option
    }

    /// As the user's file writes it.
    pub fn written(&self) -> String {
        let names = [
            (self.command, "Mod"),
            (self.control, "Ctrl"),
            (self.option, "Alt"),
            (self.shift, "Shift"),
        ];
        let names = names.iter().filter(|it| it.0).map(|it| it.1);
        let all: Vec<&str> = names.chain([self.key.as_str()]).collect();
        all.join("+")
    }

    /// Formats a shortcut according to OS conventions (`⌘K` on macOS, `Ctrl+K` on Windows).
    pub fn symbols(&self) -> String {
        self.display_for_platform(cfg!(windows))
    }

    /// Formats a shortcut for either Windows (`Ctrl+Shift+D`, `Ctrl+Enter`) or macOS (`⇧⌘D`, `⌘↩`).
    pub fn display_for_platform(&self, windows: bool) -> String {
        if windows {
            let mut parts: Vec<&str> = Vec::new();
            if self.command || self.control {
                parts.push("Ctrl");
            }
            if self.option {
                parts.push("Alt");
            }
            if self.shift {
                parts.push("Shift");
            }
            let key_label = match self.key.as_str() {
                "Enter" | "NumpadEnter" => "Enter",
                "Tab" => "Tab",
                "Space" => "Space",
                "Backspace" => "Backspace",
                "Escape" => "Esc",
                "Delete" => "Del",
                "Home" => "Home",
                "End" => "End",
                "PageUp" => "PgUp",
                "PageDown" => "PgDn",
                "ArrowLeft" => "←",
                "ArrowRight" => "→",
                "ArrowDown" => "↓",
                "ArrowUp" => "↑",
                "BracketLeft" => "[",
                "BracketRight" => "]",
                "Minus" | "NumpadSubtract" => "-",
                "Equal" => "=",
                "NumpadAdd" => "+",
                "Comma" => ",",
                "Period" => ".",
                "Slash" => "/",
                "Backslash" => "\\",
                "Semicolon" => ";",
                "Quote" => "'",
                "Backquote" => "`",
                "Insert" => "Ins",
                other => other,
            };
            parts.push(key_label);
            return parts.join("+");
        }
        let mut all = String::new();
        for (on, symbol) in [
            (self.control, '⌃'),
            (self.option, '⌥'),
            (self.shift, '⇧'),
            (self.command, '⌘'),
        ] {
            if on {
                all.push(symbol);
            }
        }
        let named = NAMED.iter().find(|it| it.0 == self.key);
        all.push_str(named.map_or(&self.key, |it| it.1));
        all
    }

    /// As the menu bar takes it.
    pub fn accelerator(&self) -> String {
        let mut all = String::new();
        let mod_name = if cfg!(windows) { "Ctrl+" } else { "Cmd+" };
        for (on, name) in [
            (self.control && !(cfg!(windows) && self.command), "Ctrl+"),
            (self.option, "Alt+"),
            (self.shift, "Shift+"),
            (self.command, mod_name),
        ] {
            if on {
                all.push_str(name);
            }
        }
        all + &self.key
    }
}

/// Formats a shortcut specification (like `"Mod+K"` or `"Mod+Enter"`) for the current platform.
pub fn shortcut(spec: &str) -> String {
    Chord::read(spec).map_or_else(|| spec.to_owned(), |c| c.symbols())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_shows_shortcuts() {
        let mac = |text: &str| Chord::read(text).map(|it| it.display_for_platform(false));
        let win = |text: &str| Chord::read(text).map(|it| it.display_for_platform(true));
        for (text, mac_expected, win_expected) in [
            ("Mod+K", "⌘K", "Ctrl+K"),
            ("cmd + shift + d", "⇧⌘D", "Ctrl+Shift+D"),
            ("Mod+Alt+ArrowLeft", "⌥⌘←", "Ctrl+Alt+←"),
            ("Ctrl+Tab", "⌃⇥", "Ctrl+Tab"),
            ("Mod+Enter", "⌘↩", "Ctrl+Enter"),
            ("Mod+Shift+]", "⇧⌘]", "Ctrl+Shift+]"),
            ("Mod+Shift+BracketRight", "⇧⌘]", "Ctrl+Shift+]"),
            ("Mod+Shift+Plus", "⇧⌘=", "Ctrl+Shift+="),
            ("Mod++", "⇧⌘=", "Ctrl+Shift+="),
            ("Mod+Ctrl+G", "⌃⌘G", "Ctrl+G"),
            ("Shift+f7", "⇧F7", "Shift+F7"),
            ("Escape", "⎋", "Esc"),
            ("Mod+Shift+Backspace", "⇧⌘⌫", "Ctrl+Shift+Backspace"),
            ("⌘,", "", ""),
        ] {
            let expected_mac = Some(mac_expected.to_owned()).filter(|it| !it.is_empty());
            let expected_win = Some(win_expected.to_owned()).filter(|it| !it.is_empty());
            assert_eq!(mac(text), expected_mac, "mac {text}");
            assert_eq!(win(text), expected_win, "win {text}");
        }
        assert_eq!(mac("DoubleTap+Shift"), None);
        for text in ["Mod+K", "Mod+Alt+Shift+BracketLeft", "Ctrl+1", "F7"] {
            assert_eq!(Chord::read(text).unwrap().written(), text);
        }
        assert_eq!(mac("Mod+Shift"), None);
        assert_eq!(mac("Mod+A+B"), None);
    }

    #[test]
    fn knows_what_was_pressed() {
        let (command, shift, option) = (Modifiers::COMMAND, Modifiers::SHIFT, Modifiers::OPTION);
        let is = |code, typed: &str, flags, text: &str| {
            assert_eq!(
                Some(Chord::pressed(code, typed, flags)),
                Chord::read(text),
                "{text}"
            );
        };
        is(40, "k", command, "Mod+K");
        is(2, "D", command | shift, "Mod+Shift+D");
        // Option and Shift type other signs there.
        is(17, "†", command | option, "Mod+Alt+T");
        is(30, "}", command | shift, "Mod+Shift+BracketRight");
        is(18, "!", command | shift, "Mod+Shift+1");
        is(24, "+", command | shift, "Mod+Shift+Plus");
        is(69, "+", command, "Mod+NumpadAdd");
        is(126, "\u{f700}", command | shift, "Mod+Shift+ArrowUp");
        is(36, "\r", command, "Mod+Enter");
        // A Cyrillic keyboard types `л` where K is.
        is(40, "л", command, "Mod+K");
        // A French one types `a` where Q is.
        is(12, "a", command, "Mod+A");
    }
}
