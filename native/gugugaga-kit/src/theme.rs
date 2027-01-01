//! Colours as the interface names them, light and dark.

#[cfg(target_os = "macos")]
use objc2::rc::Retained;
#[cfg(target_os = "macos")]
use objc2_app_kit::NSColor;
#[cfg(target_os = "macos")]
use objc2_core_foundation::CFRetained;
#[cfg(target_os = "macos")]
use objc2_core_graphics::CGColor;

use crate::ink::Ink;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn hex(value: u32) -> Self {
        Self((value >> 16) as u8, (value >> 8) as u8, value as u8)
    }

    pub fn read(text: &str) -> Option<Self> {
        Rgba::read(text).map(|it| it.rgb)
    }

    pub fn parts(self) -> (f64, f64, f64) {
        let part = |it: u8| f64::from(it) / 255.0;
        (part(self.0), part(self.1), part(self.2))
    }

    #[cfg(target_os = "macos")]
    pub fn color(self) -> Retained<NSColor> {
        let (red, green, blue) = self.parts();
        NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, 1.0)
    }

    pub fn css(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    /// Halfway to `other`, for dimmed text.
    pub fn towards(self, other: Self) -> Self {
        self.mixed(other, 0.5)
    }

    /// This much of the colour, and `other` for the rest.
    pub fn mixed(self, other: Self, share: f64) -> Self {
        let mix = |a: u8, b: u8| (f64::from(a) * share + f64::from(b) * (1.0 - share)) as u8;
        Self(
            mix(self.0, other.0),
            mix(self.1, other.1),
            mix(self.2, other.2),
        )
    }
}

impl Rgb {
    /// How bright it looks, from 0 to 1.
    pub fn light(self) -> f64 {
        let part = |it: f64| {
            if it <= 0.03928 {
                it / 12.92
            } else {
                ((it + 0.055) / 1.055).powf(2.4)
            }
        };
        let (red, green, blue) = self.parts();
        0.2126 * part(red) + 0.7152 * part(green) + 0.0722 * part(blue)
    }

    /// How well one can be read on the other, from 1 to 21.
    pub fn contrast(self, other: Self) -> f64 {
        let (a, b) = (self.light(), other.light());
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

/// A colour that may let what is under it through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub rgb: Rgb,
    pub alpha: f32,
}

impl Rgba {
    pub const fn hex(value: u32) -> Self {
        Self {
            rgb: Rgb::hex(value),
            alpha: 1.0,
        }
    }

    pub const fn alpha(self, alpha: f32) -> Self {
        Self {
            rgb: self.rgb,
            alpha,
        }
    }

    /// A colour written as `#rgb`, `#rrggbb` or `#rrggbbaa`.
    pub fn read(text: &str) -> Option<Self> {
        let digits = text.trim().strip_prefix('#')?;
        let digits: String = match digits.len() {
            3 => digits.chars().flat_map(|it| [it, it]).collect(),
            6 | 8 => digits.to_owned(),
            _ => return None,
        };
        let value = u32::from_str_radix(&digits, 16).ok()?;
        Some(if digits.len() == 8 {
            Self::hex(value >> 8).alpha((value & 0xff) as f32 / 255.0)
        } else {
            Self::hex(value)
        })
    }

    /// What it looks like on something solid.
    pub fn over(self, below: Rgb) -> Rgb {
        self.rgb.mixed(below, f64::from(self.alpha))
    }

    #[cfg(target_os = "macos")]
    pub fn color(self) -> Retained<NSColor> {
        let (red, green, blue) = self.rgb.parts();
        NSColor::colorWithSRGBRed_green_blue_alpha(red, green, blue, f64::from(self.alpha))
    }

    #[cfg(target_os = "macos")]
    pub fn layer_color(self) -> CFRetained<CGColor> {
        let (red, green, blue) = self.rgb.parts();
        CGColor::new_srgb(red, green, blue, f64::from(self.alpha))
    }

    pub fn css(self) -> String {
        let Rgb(r, g, b) = self.rgb;
        if self.alpha >= 0.999 {
            format!("#{r:02x}{g:02x}{b:02x}")
        } else {
            format!("rgba({r},{g},{b},{:.3})", self.alpha.clamp(0.0, 1.0))
        }
    }
}

/// The colours of the interface by what they are for. A surface is used with its own foreground.
#[derive(Clone, Debug)]
pub struct Theme {
    pub dark: bool,
    pub background: Rgba,
    pub foreground: Rgba,
    /// Panels that lie on the background.
    pub card: Rgba,
    /// Menus and dialogs that float above everything.
    pub popover: Rgba,
    /// The one thing to do next.
    pub primary: Rgba,
    pub primary_foreground: Rgba,
    pub secondary: Rgba,
    pub muted: Rgba,
    pub muted_foreground: Rgba,
    /// What the pointer is over, and the current row.
    pub accent: Rgba,
    pub border: Rgba,
    pub ring: Rgba,
    pub sidebar: Rgba,
    pub sidebar_accent: Rgba,
    pub editor: Rgba,
    pub destructive: Rgba,
    pub success: Rgba,
    pub warning: Rgba,
    pub info: Rgba,
    /// Behind a dialog.
    pub scrim: Rgba,
    pub git_added: Rgba,
    pub git_modified: Rgba,
    pub git_deleted: Rgba,
    pub git_renamed: Rgba,
    pub git_ignored: Rgba,
    pub terminal: Palette,
    /// The colours of code.
    pub ink: Ink,
}

impl Theme {
    pub fn dark() -> Self {
        let white = Rgba::hex(0xffffff);
        Self {
            dark: true,
            background: Rgba::hex(0x0a0a0a),
            foreground: Rgba::hex(0xf0f0f0),
            card: Rgba::hex(0x171717),
            popover: Rgba::hex(0x171717),
            primary: Rgba::hex(0xe5e5e5),
            primary_foreground: Rgba::hex(0x171717),
            secondary: Rgba::hex(0x262626),
            muted: Rgba::hex(0x262626),
            muted_foreground: Rgba::hex(0xacacac),
            accent: Rgba::hex(0x404040),
            border: white.alpha(0.07),
            ring: Rgba::hex(0x737373),
            sidebar: Rgba::hex(0x2a2a2a),
            sidebar_accent: Rgba::hex(0x353535),
            editor: Rgba::hex(0x1e1e1e),
            destructive: Rgba::hex(0xff6568),
            success: Rgba::hex(0x57ab5a),
            warning: Rgba::hex(0xd29922),
            info: Rgba::hex(0x539bf5),
            scrim: Rgba::hex(0x000000).alpha(0.5),
            git_added: Rgba::hex(0x81b88b),
            git_modified: Rgba::hex(0xe2c08d),
            git_deleted: Rgba::hex(0xc74e39),
            git_renamed: Rgba::hex(0x73c991),
            git_ignored: Rgba::hex(0x737373),
            terminal: Palette::dark(),
            ink: Ink::new(true, Rgb::hex(0x1e1e1e), Vec::new(), true),
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            background: Rgba::hex(0xffffff),
            foreground: Rgba::hex(0x0a0a0a),
            card: Rgba::hex(0xffffff),
            popover: Rgba::hex(0xffffff),
            primary: Rgba::hex(0x171717),
            primary_foreground: Rgba::hex(0xfafafa),
            secondary: Rgba::hex(0xf5f5f5),
            muted: Rgba::hex(0xf5f5f5),
            muted_foreground: Rgba::hex(0x696969),
            accent: Rgba::hex(0xebebeb),
            border: Rgba::hex(0xe5e5e5),
            ring: Rgba::hex(0xa1a1a1),
            sidebar: Rgba::hex(0xf5f5f5),
            sidebar_accent: Rgba::hex(0xeaeaea),
            editor: Rgba::hex(0xffffff),
            destructive: Rgba::hex(0xe7000b),
            success: Rgba::hex(0x1a7f37),
            warning: Rgba::hex(0x9a6700),
            info: Rgba::hex(0x0969da),
            scrim: Rgba::hex(0x000000).alpha(0.3),
            git_added: Rgba::hex(0x587c0c),
            git_modified: Rgba::hex(0x895503),
            git_deleted: Rgba::hex(0xad0707),
            git_renamed: Rgba::hex(0x007acc),
            git_ignored: Rgba::hex(0x737373),
            terminal: Palette::light(),
            ink: Ink::new(false, Rgb::hex(0xffffff), Vec::new(), true),
        }
    }
}

impl Theme {
    /// The same with the colours somebody else chose, by the names style sheets have for them.
    pub fn with(mut self, color: impl Fn(&str) -> Option<Rgba>) -> Self {
        let slots: [(&mut Rgba, &[&str]); 18] = [
            (&mut self.background, &["--background"]),
            (&mut self.foreground, &["--foreground"]),
            (&mut self.card, &["--card", "--background"]),
            (&mut self.popover, &["--popover", "--card", "--background"]),
            (&mut self.primary, &["--primary"]),
            (&mut self.primary_foreground, &["--primary-foreground"]),
            (&mut self.secondary, &["--secondary", "--muted"]),
            (&mut self.muted, &["--muted", "--secondary"]),
            (&mut self.muted_foreground, &["--muted-foreground"]),
            (&mut self.accent, &["--accent", "--muted"]),
            (&mut self.border, &["--border", "--sidebar-border"]),
            (&mut self.ring, &["--ring"]),
            (
                &mut self.sidebar,
                &["--worktree-sidebar", "--sidebar", "--card"],
            ),
            (
                &mut self.sidebar_accent,
                &["--worktree-sidebar-accent", "--sidebar-accent", "--accent"],
            ),
            (&mut self.editor, &["--editor-surface", "--background"]),
            (&mut self.destructive, &["--destructive"]),
            (&mut self.success, &["--success"]),
            (&mut self.warning, &["--warning"]),
        ];
        for (slot, names) in slots {
            if let Some(chosen) = names.iter().find_map(|it| color(it)) {
                *slot = chosen;
            }
        }
        self
    }
}

/// What a terminal draws with.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub selection: Rgb,
    pub ansi: [Rgb; 16],
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            foreground: Rgb::hex(0xf0f0f0),
            background: Rgb::hex(0x0a0a0a),
            cursor: Rgb::hex(0xf0f0f0),
            selection: Rgb::hex(0x404040),
            ansi: [
                0x262626, 0xe5534b, 0x57ab5a, 0xc69026, 0x539bf5, 0xb083f0, 0x39c5cf, 0xd4d4d4,
                0x737373, 0xf47067, 0x6bc46d, 0xdaaa3f, 0x6cb6ff, 0xdcbdfb, 0x56d4dd, 0xffffff,
            ]
            .map(Rgb::hex),
        }
    }

    pub fn light() -> Self {
        Self {
            foreground: Rgb::hex(0x0a0a0a),
            background: Rgb::hex(0xffffff),
            cursor: Rgb::hex(0x0a0a0a),
            selection: Rgb::hex(0xd4d4d4),
            ansi: [
                0x171717, 0xcf222e, 0x116329, 0x7d4e00, 0x0969da, 0x8250df, 0x1b7c83, 0x6e7781,
                0x57606a, 0xa40e26, 0x1a7f37, 0x633c01, 0x218bff, 0xa475f9, 0x3192aa, 0x8c959f,
            ]
            .map(Rgb::hex),
        }
    }

    /// One with colours of somebody's own, by the names terminals' themes have for them. The others
    /// stay as they are here.
    pub fn with(mut self, color: impl Fn(&str) -> Option<Rgb>) -> Self {
        const ANSI: [&str; 8] = [
            "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
        ];
        let own = |name: &str, slot: &mut Rgb| {
            if let Some(chosen) = color(name) {
                *slot = chosen;
            }
        };
        own("foreground", &mut self.foreground);
        own("background", &mut self.background);
        self.cursor = color("cursor").unwrap_or(self.foreground);
        self.selection = color("selectionBackground")
            .unwrap_or_else(|| self.foreground.mixed(self.background, 0.25));
        for (at, name) in ANSI.iter().enumerate() {
            own(name, &mut self.ansi[at]);
            let (first, rest) = name.split_at(1);
            let bright = format!("bright{}{rest}", first.to_uppercase());
            self.ansi[at + 8] = color(&bright).unwrap_or(self.ansi[at]);
        }
        self
    }

    /// The colours of a text that was looked for, and of the place the user is at.
    pub fn found(&self, here: bool) -> (Rgb, Rgb) {
        let Rgb(red, green, blue) = self.background;
        let dark = u32::from(red) + u32::from(green) + u32::from(blue) < 384;
        match (dark, here) {
            (_, true) => (Rgb::hex(0x0a0a0a), Rgb::hex(0xffb224)),
            (true, false) => (Rgb::hex(0xffffff), Rgb::hex(0x6e5211)),
            (false, false) => (Rgb::hex(0x0a0a0a), Rgb::hex(0xffe8a3)),
        }
    }

    /// One of the 256 colours programs name by number.
    pub fn indexed(&self, index: u8) -> Rgb {
        match index {
            0..=15 => self.ansi[usize::from(index)],
            16..=231 => {
                let index = index - 16;
                let level = |step: u8| if step == 0 { 0 } else { 55 + step * 40 };
                Rgb(level(index / 36), level(index / 6 % 6), level(index % 6))
            }
            232..=255 => {
                let gray = 8 + (index - 232) * 10;
                Rgb(gray, gray, gray)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_colors_of_others() {
        assert_eq!(Rgba::read("#abc"), Some(Rgba::hex(0xaabbcc)));
        assert_eq!(Rgba::read("#11223380").unwrap().rgb, Rgb::hex(0x112233));
        assert_eq!((Rgba::read("#12"), Rgba::read("red")), (None, None));
        let named = |all: &'static [(&'static str, &'static str)]| {
            move |name: &str| Rgba::read(all.iter().find(|it| it.0 == name)?.1)
        };
        let theme =
            Theme::dark().with(named(&[("--background", "#101010"), ("--card", "#202020")]));
        assert_eq!(theme.background, Rgba::hex(0x101010));
        assert_eq!(theme.popover, Rgba::hex(0x202020));
        assert_eq!(theme.success, Theme::dark().success);
        let shades = named(&[
            ("foreground", "#eeeeee"),
            ("red", "#ff0000"),
            ("brightBlue", "#0000ff"),
        ]);
        let palette = Palette::dark().with(|it| shades(it).map(|it| it.rgb));
        assert_eq!(palette.cursor, Rgb::hex(0xeeeeee));
        assert_eq!(
            (palette.ansi[1], palette.ansi[9]),
            (Rgb::hex(0xff0000), Rgb::hex(0xff0000))
        );
        assert_eq!(palette.ansi[12], Rgb::hex(0x0000ff));
    }

    #[test]
    fn knows_the_256_colors() {
        let palette = Palette::dark();
        assert_eq!(palette.indexed(1), palette.ansi[1]);
        assert_eq!(palette.indexed(16), Rgb(0, 0, 0));
        assert_eq!(palette.indexed(196), Rgb(255, 0, 0));
        assert_eq!(palette.indexed(231), Rgb(255, 255, 255));
        assert_eq!(palette.indexed(232), Rgb(8, 8, 8));
        assert_eq!(palette.indexed(255), Rgb(238, 238, 238));
    }
}
