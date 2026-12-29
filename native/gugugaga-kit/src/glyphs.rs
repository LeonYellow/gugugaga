//! Characters on a grid: every one is looked up once and then drawn where its cell is.

use objc2_app_kit::NSFont;
use objc2_core_foundation::{CFRange, CFRetained, CFString, CGPoint, CGSize};
use objc2_core_graphics::{CGContext, CGGlyph};
use objc2_core_text::{CTFont, CTFontOrientation, CTFontSymbolicTraits};
use std::collections::HashMap;
use std::ptr::{null, NonNull};
use unicode_width::UnicodeWidthChar;

use crate::zoom;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Weight {
    pub bold: bool,
    pub italic: bool,
}

/// A font of [`Glyphs`] and a character's number in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Glyph {
    pub font: usize,
    pub glyph: CGGlyph,
}

/// A monospaced font in its weights, with whatever other fonts characters it lacks come from.
pub struct Glyphs {
    fonts: Vec<CFRetained<CTFont>>,
    known: HashMap<(char, Weight), Option<Glyph>>,
    /// The size of a cell. Rows are as high as whole dots of the screen, so that they never blur.
    pub cell: CGSize,
    /// From the top of a cell to the line letters stand on.
    pub baseline: f64,
}

const PLAIN: Weight = Weight {
    bold: false,
    italic: false,
};

impl Glyphs {
    /// `spacing` is how high lines are, compared to what is usual.
    pub fn new(name: &str, size: f64, spacing: f64) -> Self {
        let plain = monospaced(name, size);
        let styled = |traits: CTFontSymbolicTraits| {
            // SAFETY: a null matrix means none; a font without the style keeps its own.
            unsafe { plain.copy_with_symbolic_traits(0.0, null(), traits, traits) }
                .unwrap_or_else(|| plain.clone())
        };
        let (bold, italic) = (
            CTFontSymbolicTraits::TraitBold,
            CTFontSymbolicTraits::TraitItalic,
        );
        let fonts = vec![styled(bold), styled(italic), styled(bold | italic)];
        // SAFETY: these only read the font.
        let (ascent, descent, leading) =
            unsafe { (plain.ascent(), plain.descent(), plain.leading()) };
        let height = zoom::next((ascent + descent + leading) * 1.15 * spacing.clamp(0.8, 2.5));
        let baseline = zoom::near((height - ascent - descent) / 2.0 + ascent);
        let mut glyphs = Self {
            fonts: std::iter::once(plain).chain(fonts).collect(),
            known: HashMap::new(),
            cell: CGSize::new(size * 0.6, height),
            baseline,
        };
        if let Some(letter) = glyphs.find('M', PLAIN) {
            glyphs.cell.width = glyphs.advance(letter);
        }
        glyphs
    }

    fn advance(&self, mut letter: Glyph) -> f64 {
        // SAFETY: one glyph is passed, and only the sum is asked for.
        unsafe {
            self.fonts[letter.font].advances_for_glyphs(
                CTFontOrientation::Horizontal,
                NonNull::from(&mut letter.glyph),
                std::ptr::null_mut(),
                1,
            )
        }
    }

    /// The glyph for a character, or none when no font on this computer has one.
    pub fn find(&mut self, letter: char, weight: Weight) -> Option<Glyph> {
        if let Some(known) = self.known.get(&(letter, weight)) {
            return *known;
        }
        let own = usize::from(weight.bold) + 2 * usize::from(weight.italic);
        let found = glyph_in(&self.fonts[own], letter)
            .map(|glyph| Glyph { font: own, glyph })
            .or_else(|| self.elsewhere(own, letter));
        self.known.insert((letter, weight), found);
        found
    }

    fn elsewhere(&mut self, own: usize, letter: char) -> Option<Glyph> {
        let mut text = String::from(letter);
        if letter.width() == Some(1) {
            // Some signs are a letter in one font and a picture in another, which needs two cells.
            text.push('\u{fe0e}');
        }
        let range = CFRange {
            location: 0,
            length: text.encode_utf16().count() as isize,
        };
        let text = CFString::from_str(&text);
        // SAFETY: the range is that of the whole string.
        let other = unsafe { self.fonts[own].for_string(&text, range) };
        let glyph = glyph_in(&other, letter)?;
        let font = self
            .fonts
            .iter()
            .position(|it| *it == other)
            .unwrap_or_else(|| {
                self.fonts.push(other);
                self.fonts.len() - 1
            });
        Some(Glyph { font, glyph })
    }

    /// Draws glyphs of one font in the colour set before. Points are where letters stand, measured
    /// down from the top as in a flipped view.
    pub fn draw(&self, context: &CGContext, font: usize, glyphs: &[CGGlyph], points: &[CGPoint]) {
        let count = glyphs.len().min(points.len());
        let (Some(glyphs), Some(points)) = (glyphs.first(), points.first()) else {
            return;
        };
        // SAFETY: both point at `count` values that outlive the call.
        unsafe {
            self.fonts[font].draw_glyphs(
                NonNull::from(glyphs),
                NonNull::from(points),
                count,
                context,
            );
        }
    }
}

/// The font of this name. The system's own monospaced one, which programs cannot name, stands in for
/// names nobody knows and for fonts whose letters differ in width.
fn monospaced(name: &str, size: f64) -> CFRetained<CTFont> {
    // SAFETY: a null matrix means none, and the rest only reads the font.
    let (named, family, traits) = unsafe {
        let named = CTFont::with_name(&CFString::from_str(name), size, null());
        let (family, traits) = (named.family_name().to_string(), named.symbolic_traits());
        (named, family, traits)
    };
    if family.eq_ignore_ascii_case(name) && traits.contains(CTFontSymbolicTraits::TraitMonoSpace) {
        return named;
    }
    let own = NSFont::monospacedSystemFontOfSize_weight(size, 0.0);
    // SAFETY: AppKit's fonts are Core Text's under another name.
    unsafe { CFRetained::retain(NonNull::from(&*own).cast()) }
}

fn glyph_in(font: &CTFont, letter: char) -> Option<CGGlyph> {
    let mut units = [0_u16; 2];
    let count = letter.encode_utf16(&mut units).len();
    let mut glyphs = [0_u16; 2];
    // SAFETY: both arrays hold at least `count` values.
    let all = unsafe {
        font.glyphs_for_characters(
            NonNull::from(&mut units[0]),
            NonNull::from(&mut glyphs[0]),
            count as isize,
        )
    };
    (all && glyphs[0] != 0).then_some(glyphs[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_are_equally_wide_in_any_font() {
        for name in ["SF Mono", "Helvetica", "No Such Font", "Menlo"] {
            let mut glyphs = Glyphs::new(name, 14.0, 1.0);
            let widths = ['i', 'M', '%'].map(|it| {
                let glyph = glyphs.find(it, PLAIN).unwrap();
                glyphs.advance(glyph)
            });
            assert!(
                widths
                    .iter()
                    .all(|it| (it - glyphs.cell.width).abs() < 0.01),
                "{name} {widths:?}"
            );
        }
    }

    #[test]
    fn finds_letters_in_other_fonts() {
        let mut glyphs = Glyphs::new("Menlo", 13.0, 1.0);
        assert!(glyphs.cell.width > 5.0 && glyphs.cell.width < 10.0);
        assert!(glyphs.baseline > 5.0 && glyphs.baseline < glyphs.cell.height);
        let latin = glyphs.find('a', PLAIN).unwrap();
        assert_eq!(latin.font, 0);
        let han = glyphs.find('中', PLAIN).unwrap();
        assert!(han.font > 3);
        assert_eq!(glyphs.find('中', PLAIN), Some(han));
        let bold = Weight {
            bold: true,
            italic: false,
        };
        assert_eq!(glyphs.find('a', bold).unwrap().font, 1);
        assert!(glyphs.find('😀', PLAIN).is_some());
    }

    #[test]
    fn signs_of_one_cell_are_letters_and_not_pictures() {
        for name in ["SF Mono", "Menlo"] {
            let mut glyphs = Glyphs::new(name, 14.0, 1.0);
            for letter in ['⏺', '⏸', '✉', '✔', '⚠', 'ℹ', '✻'] {
                let glyph = glyphs.find(letter, PLAIN).unwrap();
                let wide = glyphs.advance(glyph) / glyphs.cell.width;
                assert!(wide < 1.3, "{letter} of {name} takes {wide} cells");
            }
            let watch = glyphs.find('⌚', PLAIN).unwrap();
            assert!(glyphs.advance(watch) > 1.5 * glyphs.cell.width);
        }
    }
}
