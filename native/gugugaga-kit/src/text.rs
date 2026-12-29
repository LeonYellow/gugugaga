//! Fonts, and text the way AppKit wants it.

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::{
    NSAttributedStringNSExtendedStringDrawing, NSBackgroundColorAttributeName,
    NSBaselineOffsetAttributeName, NSFont, NSFontAttributeName, NSFontDescriptorSymbolicTraits,
    NSForegroundColorAttributeName, NSLineBreakMode, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSStrikethroughStyleAttributeName, NSStringDrawingOptions,
    NSTextAlignment, NSUnderlineStyleAttributeName,
};
use objc2_foundation::{
    NSAttributedString, NSMutableAttributedString, NSNumber, NSRange, NSSize, NSString,
};
use std::cell::RefCell;
use std::collections::HashMap;

use crate::element::{Align, Span, Thickness, Words};
use crate::theme::Rgba;

/// Lines are this much higher than their letters are large.
const LINE: f64 = 1.45;

type FontKey = (u32, Thickness, bool, bool);

thread_local! {
    static FONTS: RefCell<HashMap<FontKey, Retained<NSFont>>> = RefCell::default();
}

/// The system's font, or its monospaced one.
pub fn font(size: f64, thickness: Thickness, mono: bool, italic: bool) -> Retained<NSFont> {
    let key = ((size * 100.0) as u32, thickness, mono, italic);
    FONTS.with_borrow_mut(|fonts| {
        fonts
            .entry(key)
            .or_insert_with(|| {
                let weight = match thickness {
                    Thickness::Regular => 0.0,
                    Thickness::Medium => 0.23,
                    Thickness::Semibold => 0.3,
                    Thickness::Bold => 0.4,
                };
                let plain = if mono {
                    NSFont::monospacedSystemFontOfSize_weight(size, weight)
                } else {
                    NSFont::systemFontOfSize_weight(size, weight)
                };
                if !italic {
                    return plain;
                }
                let slanted = plain
                    .fontDescriptor()
                    .fontDescriptorWithSymbolicTraits(NSFontDescriptorSymbolicTraits::TraitItalic);
                NSFont::fontWithDescriptor_size(&slanted, size).unwrap_or(plain)
            })
            .clone()
    })
}

pub fn line_height(size: f64) -> f64 {
    (size * LINE).round()
}

/// What spans look like that say nothing else about themselves.
pub struct Base<'a> {
    /// The name of a font for all of it, or none for one of the system's own.
    pub family: Option<&'a str>,
    pub size: f64,
    /// Of a line.
    pub height: f64,
    pub thickness: Thickness,
    pub mono: bool,
    pub color: Rgba,
}

/// A span with its font and colours.
pub fn run(span: &Span, text: &NSString, base: &Base<'_>) -> Retained<NSMutableAttributedString> {
    let part = NSMutableAttributedString::initWithString(NSMutableAttributedString::alloc(), text);
    let all = NSRange::new(0, part.length());
    let thickness = span.thickness.unwrap_or(base.thickness);
    let mono = base.mono || span.mono;
    // Letters of the same width look larger than others.
    let size = if span.mono && !base.mono {
        (base.size * 0.92).round()
    } else {
        base.size
    };
    let own = base.family.filter(|it| !it.is_empty());
    let own = own.and_then(|it| NSFont::fontWithName_size(&NSString::from_str(it), size));
    let font = own.unwrap_or_else(|| font(size, thickness, mono, span.italic));
    // Letters stand at the bottom of a line that is higher than they are.
    let natural = font.ascender() - font.descender();
    let lift = NSNumber::new_f64(((base.height - natural) / 2.0).max(0.0));
    let color = span.color.unwrap_or(base.color).color();
    // SAFETY: each value has the type its attribute asks for.
    unsafe {
        part.addAttribute_value_range(NSFontAttributeName, &font, all);
        part.addAttribute_value_range(NSForegroundColorAttributeName, &color, all);
        part.addAttribute_value_range(NSBaselineOffsetAttributeName, &lift, all);
        if let Some(background) = span.background {
            let background = background.color();
            part.addAttribute_value_range(NSBackgroundColorAttributeName, &background, all);
        }
        let single = NSNumber::new_isize(1);
        if span.strike {
            part.addAttribute_value_range(NSStrikethroughStyleAttributeName, &single, all);
        }
        if span.underline {
            part.addAttribute_value_range(NSUnderlineStyleAttributeName, &single, all);
        }
    }
    part
}

/// The text of [`Words`] with fonts, colours and line height.
pub fn attributed(words: &Words) -> Retained<NSMutableAttributedString> {
    let whole = NSMutableAttributedString::new();
    let height = line_height(words.size);
    let style = NSMutableParagraphStyle::new();
    style.setMinimumLineHeight(height);
    style.setMaximumLineHeight(height);
    style.setAlignment(match words.align {
        Align::Start => NSTextAlignment::Natural,
        Align::Center => NSTextAlignment::Center,
        Align::End => NSTextAlignment::Right,
    });
    style.setLineBreakMode(if words.lines == 1 {
        NSLineBreakMode::ByTruncatingTail
    } else {
        NSLineBreakMode::ByWordWrapping
    });
    let base = Base {
        family: None,
        size: words.size,
        height,
        thickness: words.thickness,
        mono: words.mono,
        color: words.color,
    };
    for span in &words.spans {
        let text = if words.lines == 1 && span.text.contains('\n') {
            NSString::from_str(&span.text.replace('\n', " "))
        } else {
            NSString::from_str(&span.text)
        };
        whole.appendAttributedString(&run(span, &text, &base));
    }
    let all = NSRange::new(0, whole.length());
    // SAFETY: a paragraph style is what this attribute asks for.
    unsafe { whole.addAttribute_value_range(NSParagraphStyleAttributeName, &style, all) };
    whole
}

pub fn drawing_options() -> NSStringDrawingOptions {
    NSStringDrawingOptions::UsesLineFragmentOrigin
        | NSStringDrawingOptions::TruncatesLastVisibleLine
}

/// How much room text takes when it may be `width` wide and `lines` high.
pub fn measure(text: &NSAttributedString, size: f64, lines: usize, width: Option<f64>) -> NSSize {
    let height = line_height(size);
    if text.length() == 0 {
        return NSSize::new(0.0, height);
    }
    let room = NSSize::new(width.unwrap_or(1e6).max(1.0), 1e6);
    let room = if lines == 1 {
        NSSize::new(1e6, 1e6)
    } else {
        room
    };
    let taken = text.boundingRectWithSize_options_context(
        room,
        NSStringDrawingOptions::UsesLineFragmentOrigin,
        None,
    );
    let most = if lines == 0 {
        f64::INFINITY
    } else {
        lines as f64 * height
    };
    NSSize::new(
        taken.size.width.ceil(),
        taken.size.height.ceil().clamp(height, most),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::span;
    use crate::theme::Rgba;

    fn words(text: &str, lines: usize) -> Words {
        Words {
            spans: vec![span(text)],
            size: 13.0,
            thickness: Thickness::Regular,
            mono: false,
            color: Rgba::hex(0),
            lines,
            align: Align::Start,
        }
    }

    #[test]
    fn measures_lines() {
        let height = line_height(13.0);
        let long = "一二三四五六七八九十 ".repeat(20);
        let one = attributed(&words(&long, 1));
        assert_eq!(measure(&one, 13.0, 1, Some(100.0)).height, height);
        let any = attributed(&words(&long, 0));
        let tall = measure(&any, 13.0, 0, Some(100.0));
        assert!(tall.height > 5.0 * height && tall.width <= 101.0);
        assert_eq!(measure(&any, 13.0, 3, Some(100.0)).height, 3.0 * height);
        // Letters of another font do not push lines apart.
        let mixed = attributed(&words("a\n中\n😀", 0));
        assert_eq!(measure(&mixed, 13.0, 0, None).height, 3.0 * height);
        assert_eq!(
            measure(&attributed(&words("", 0)), 13.0, 0, None).height,
            height
        );
    }
}
