//! What terminals send for keys: the sequences of xterm, and those of the kitty protocol for
//! programs that ask to have every key told apart.

use alacritty_terminal::term::TermMode;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub shift: bool,
    pub option: bool,
    pub control: bool,
    pub command: bool,
}

impl Held {
    /// The modifiers as a number, the way both kinds of sequences write them.
    fn number(self) -> u8 {
        1 + u8::from(self.shift)
            + 2 * u8::from(self.option)
            + 4 * u8::from(self.control)
            + 8 * u8::from(self.command)
    }

    fn any(self) -> bool {
        self != Self::default()
    }
}

/// Keys that have a name instead of a letter, by their number on the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Named {
    /// Ends in this letter after `CSI`, or `SS3` while the program wants application keys.
    Letter(char),
    /// `CSI number ~`.
    Tilde(u8),
    /// Sends one character, and has this number in the kitty protocol.
    Plain(char, u32),
}

fn named(code: u16) -> Option<Named> {
    Some(match code {
        126 => Named::Letter('A'),
        125 => Named::Letter('B'),
        124 => Named::Letter('C'),
        123 => Named::Letter('D'),
        115 => Named::Letter('H'),
        119 => Named::Letter('F'),
        122 => Named::Letter('P'),
        120 => Named::Letter('Q'),
        99 => Named::Letter('R'),
        118 => Named::Letter('S'),
        96 => Named::Tilde(15),
        97 => Named::Tilde(17),
        98 => Named::Tilde(18),
        100 => Named::Tilde(19),
        101 => Named::Tilde(20),
        109 => Named::Tilde(21),
        103 => Named::Tilde(23),
        111 => Named::Tilde(24),
        114 => Named::Tilde(2),
        117 => Named::Tilde(3),
        116 => Named::Tilde(5),
        121 => Named::Tilde(6),
        36 | 76 => Named::Plain('\r', 13),
        48 => Named::Plain('\t', 9),
        51 => Named::Plain('\u{7f}', 127),
        53 => Named::Plain('\u{1b}', 27),
        _ => return None,
    })
}

/// What to send for a key, or none when it types text or belongs to an input method. `letter` is what
/// the key would type without modifiers.
pub fn encode(
    code: u16,
    letter: &str,
    held: Held,
    option_is_meta: bool,
    mode: TermMode,
) -> Option<String> {
    let kitty = mode.contains(TermMode::DISAMBIGUATE_ESC_CODES)
        || mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
    if held.command {
        if held.control || held.option || held.shift {
            return None;
        }
        return match code {
            // Standard macOS line editing in terminals.
            51 => Some("\u{15}".into()),
            117 => Some("\u{b}".into()),
            123 => Some(if kitty { "\u{1b}[H" } else { "\u{1}" }.into()),
            124 => Some(if kitty { "\u{1b}[F" } else { "\u{5}" }.into()),
            _ => None,
        };
    }
    if !kitty && held.option && !held.control && !held.shift {
        match code {
            // macOS Option+Arrow / Option+ForwardDelete word navigation.
            123 => return Some("\u{1b}b".into()),
            124 => return Some("\u{1b}f".into()),
            117 => return Some("\u{1b}d".into()),
            _ => {}
        }
    }
    if let Some(key) = named(code) {
        return Some(encode_named(key, held, kitty, mode));
    }
    let typed = letter.chars().next().filter(|it| !it.is_control())?;
    if !held.control && !(held.option && option_is_meta) {
        return None;
    }
    if kitty {
        let plain = typed.to_lowercase().next().unwrap_or(typed);
        return Some(format!("\u{1b}[{};{}u", u32::from(plain), held.number()));
    }
    let mut sent = String::new();
    if held.option && option_is_meta {
        sent.push('\u{1b}');
    }
    if held.control {
        sent.push(control(typed)?);
    } else if held.shift {
        sent.extend(typed.to_uppercase());
    } else {
        sent.push(typed);
    }
    Some(sent)
}

/// The control character of a letter.
fn control(letter: char) -> Option<char> {
    Some(match letter.to_ascii_lowercase() {
        it @ 'a'..='z' => char::from(it as u8 - b'a' + 1),
        ' ' | '2' | '@' => '\0',
        '[' | '3' => '\u{1b}',
        '\\' | '4' => '\u{1c}',
        ']' | '5' => '\u{1d}',
        '6' | '^' => '\u{1e}',
        '/' | '7' | '-' | '_' => '\u{1f}',
        '8' | '?' => '\u{7f}',
        _ => return None,
    })
}

fn encode_named(key: Named, held: Held, kitty: bool, mode: TermMode) -> String {
    let number = held.number();
    match key {
        Named::Letter(letter) if held.any() => format!("\u{1b}[1;{number}{letter}"),
        Named::Letter(letter @ 'P'..='S') => format!("\u{1b}O{letter}"),
        Named::Letter(letter) if mode.contains(TermMode::APP_CURSOR) => format!("\u{1b}O{letter}"),
        Named::Letter(letter) => format!("\u{1b}[{letter}"),
        Named::Tilde(code) if held.any() => format!("\u{1b}[{code};{number}~"),
        Named::Tilde(code) => format!("\u{1b}[{code}~"),
        Named::Plain(sent, code) => {
            let every = mode.contains(TermMode::REPORT_ALL_KEYS_AS_ESC);
            // Enter, Tab and Backspace stay as they are, so a shell stays usable after a crash.
            if kitty && (held.any() || every || code == 27) {
                return if held.any() {
                    format!("\u{1b}[{code};{number}u")
                } else {
                    format!("\u{1b}[{code}u")
                };
            }
            match (code, held) {
                (9, Held { shift: true, .. }) => "\u{1b}[Z".into(),
                // Agents take this for a new line in a prompt.
                (13, Held { shift: true, .. } | Held { option: true, .. }) => "\u{1b}\r".into(),
                (127, Held { control: true, .. }) => "\u{8}".into(),
                (127 | 27, Held { option: true, .. }) => format!("\u{1b}{sent}"),
                _ => sent.into(),
            }
        }
    }
}

/// What a mouse does, for programs that want to hear of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mouse {
    Press(u8),
    Release(u8),
    /// Moves with this button held, or none.
    Move(Option<u8>),
    WheelUp,
    WheelDown,
}

/// The report of a mouse event at a cell, counted from zero.
pub fn report(mouse: Mouse, column: usize, row: usize, held: Held, mode: TermMode) -> String {
    let (button, released) = match mouse {
        Mouse::Press(button) => (button, false),
        Mouse::Release(button) => (button, true),
        Mouse::Move(button) => (32 + button.unwrap_or(3), false),
        Mouse::WheelUp => (64, false),
        Mouse::WheelDown => (65, false),
    };
    let button =
        button + 4 * u8::from(held.shift) + 8 * u8::from(held.option) + 16 * u8::from(held.control);
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if released { 'm' } else { 'M' };
        return format!("\u{1b}[<{button};{};{}{end}", column + 1, row + 1);
    }
    // The old way has room for 223 columns, and does not say which button was let go.
    let button = if released { button | 3 } else { button };
    let place = |at: usize| char::from(32 + 1 + at.min(222) as u8);
    format!(
        "\u{1b}[M{}{}{}",
        char::from(32 + button),
        place(column),
        place(row)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Held = Held {
        shift: false,
        option: false,
        control: false,
        command: false,
    };
    const CONTROL: Held = Held {
        control: true,
        ..PLAIN
    };
    const SHIFT: Held = Held {
        shift: true,
        ..PLAIN
    };
    const OPTION: Held = Held {
        option: true,
        ..PLAIN
    };

    #[test]
    fn encodes_like_xterm() {
        let none = TermMode::NONE;
        let key = |code, letter, held| encode(code, letter, held, false, none);
        assert_eq!(key(126, "", PLAIN).as_deref(), Some("\u{1b}[A"));
        assert_eq!(
            encode(126, "", PLAIN, false, TermMode::APP_CURSOR).as_deref(),
            Some("\u{1b}OA")
        );
        assert_eq!(key(124, "", OPTION).as_deref(), Some("\u{1b}f"));
        assert_eq!(key(123, "", OPTION).as_deref(), Some("\u{1b}b"));
        assert_eq!(key(117, "", OPTION).as_deref(), Some("\u{1b}d"));
        let cmd = Held {
            command: true,
            ..PLAIN
        };
        assert_eq!(key(123, "", cmd).as_deref(), Some("\u{1}"));
        assert_eq!(key(124, "", cmd).as_deref(), Some("\u{5}"));
        assert_eq!(key(51, "", cmd).as_deref(), Some("\u{15}"));
        assert_eq!(key(117, "", cmd).as_deref(), Some("\u{b}"));
        assert_eq!(key(8, "c", CONTROL).as_deref(), Some("\u{3}"));
        assert_eq!(key(36, "\r", PLAIN).as_deref(), Some("\r"));
        assert_eq!(key(36, "\r", SHIFT).as_deref(), Some("\u{1b}\r"));
        assert_eq!(key(48, "\t", SHIFT).as_deref(), Some("\u{1b}[Z"));
        assert_eq!(key(117, "", CONTROL).as_deref(), Some("\u{1b}[3;5~"));
        // Typing is left to the input method, and so is Option unless it means Meta.
        assert_eq!(key(0, "a", PLAIN), None);
        assert_eq!(key(0, "a", OPTION), None);
        assert_eq!(
            encode(0, "b", OPTION, true, none).as_deref(),
            Some("\u{1b}b")
        );
        assert_eq!(
            key(
                0,
                "c",
                Held {
                    command: true,
                    ..PLAIN
                }
            ),
            None
        );
    }

    #[test]
    fn tells_keys_apart_when_asked() {
        let kitty = TermMode::DISAMBIGUATE_ESC_CODES;
        let key = |code, letter, held| encode(code, letter, held, true, kitty);
        assert_eq!(key(53, "", PLAIN).as_deref(), Some("\u{1b}[27u"));
        assert_eq!(key(36, "\r", PLAIN).as_deref(), Some("\r"));
        assert_eq!(key(36, "\r", SHIFT).as_deref(), Some("\u{1b}[13;2u"));
        assert_eq!(key(8, "c", CONTROL).as_deref(), Some("\u{1b}[99;5u"));
        assert_eq!(key(124, "", OPTION).as_deref(), Some("\u{1b}[1;3C"));
        let cmd = Held {
            command: true,
            ..PLAIN
        };
        assert_eq!(key(123, "", cmd).as_deref(), Some("\u{1b}[H"));
        assert_eq!(key(124, "", cmd).as_deref(), Some("\u{1b}[F"));
    }

    #[test]
    fn reports_the_mouse() {
        let sgr = TermMode::SGR_MOUSE;
        assert_eq!(report(Mouse::Press(0), 4, 2, PLAIN, sgr), "\u{1b}[<0;5;3M");
        assert_eq!(
            report(Mouse::Release(0), 4, 2, PLAIN, sgr),
            "\u{1b}[<0;5;3m"
        );
        assert_eq!(
            report(Mouse::WheelDown, 0, 0, SHIFT, sgr),
            "\u{1b}[<69;1;1M"
        );
        assert_eq!(
            report(Mouse::Press(0), 0, 0, PLAIN, TermMode::NONE),
            "\u{1b}[M !!"
        );
    }
}
