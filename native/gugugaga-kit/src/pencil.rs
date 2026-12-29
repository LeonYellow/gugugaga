//! Lines, shapes and letters that are drawn freely, on the screen or onto a picture.

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::{
    NSAttributedStringNSStringDrawing, NSBezierPath, NSBitmapImageRep, NSColor,
    NSCompositingOperation, NSDeviceRGBColorSpace, NSFontAttributeName,
    NSForegroundColorAttributeName, NSGraphicsContext, NSImage, NSLineCapStyle, NSLineJoinStyle,
    NSShadow, NSShadowAttributeName,
};
use objc2_core_graphics::CGContext;
use objc2_foundation::{
    NSAttributedString, NSData, NSMutableDictionary, NSPoint, NSRect, NSSize, NSString,
};

use crate::element::{Stroke, Thickness};
use crate::text;

fn point(it: &(f64, f64)) -> NSPoint {
    NSPoint::new(it.0, it.1)
}

fn between(a: &(f64, f64), b: &(f64, f64)) -> NSRect {
    NSRect::new(
        NSPoint::new(a.0.min(b.0), a.1.min(b.1)),
        NSSize::new((a.0 - b.0).abs(), (a.1 - b.1).abs()),
    )
}

/// Letters that can be told from whatever lies below them.
fn letters(text: &str, size: f64, color: crate::theme::Rgba) -> Retained<NSAttributedString> {
    let halo = NSShadow::new();
    halo.setShadowBlurRadius(size / 7.0);
    halo.setShadowOffset(NSSize::ZERO);
    // Only on white itself nobody could read white letters.
    let around = if color.rgb.contrast(crate::theme::Rgb::hex(0xffffff)) < 1.5 {
        NSColor::colorWithSRGBRed_green_blue_alpha(0.0, 0.0, 0.0, 0.8)
    } else {
        NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 1.0, 1.0, 0.95)
    };
    halo.setShadowColor(Some(&around));
    let look = NSMutableDictionary::new();
    // SAFETY: each value has the type its attribute asks for.
    unsafe {
        let font = text::font(size, Thickness::Semibold, false, false);
        look.insert(
            NSFontAttributeName,
            font.as_ref() as &objc2::runtime::AnyObject,
        );
        look.insert(NSForegroundColorAttributeName, color.color().as_ref());
        look.insert(NSShadowAttributeName, halo.as_ref());
        NSAttributedString::initWithString_attributes(
            NSAttributedString::alloc(),
            &NSString::from_str(text),
            Some(&look),
        )
    }
}

/// How much room drawn letters take.
pub fn extent(text: &str, size: f64) -> (f64, f64) {
    let size = letters(text, size, crate::theme::Rgba::hex(0)).size();
    (size.width, size.height)
}

/// Draws in the coordinates of the current context, which begin at the top left corner.
pub(crate) fn paint(stroke: &Stroke) {
    match stroke {
        Stroke::Line {
            points,
            color,
            width,
            round,
        } => {
            let [first, between @ .., last] = points.as_slice() else {
                return;
            };
            let path = NSBezierPath::new();
            path.setLineWidth(*width);
            path.moveToPoint(point(first));
            let ends = between.iter().skip(1).chain([last]);
            for (corner, next) in between.iter().zip(ends) {
                path.appendBezierPathWithArcFromPoint_toPoint_radius(
                    point(corner),
                    point(next),
                    *round,
                );
            }
            path.lineToPoint(point(last));
            color.color().setStroke();
            path.stroke();
        }
        Stroke::Dot { at, radius, color } => {
            let size = NSSize::new(radius * 2.0, radius * 2.0);
            let place = NSRect::new(NSPoint::new(at.0 - radius, at.1 - radius), size);
            color.color().setFill();
            NSBezierPath::bezierPathWithOvalInRect(place).fill();
        }
        Stroke::Ink {
            points,
            color,
            width,
        } => {
            let Some((first, rest)) = points.split_first() else {
                return;
            };
            let path = NSBezierPath::new();
            path.setLineWidth(*width);
            path.setLineCapStyle(NSLineCapStyle::Round);
            path.setLineJoinStyle(NSLineJoinStyle::Round);
            path.moveToPoint(point(first));
            // From the middle of each piece to that of the next, so that no corner shows.
            for pair in rest.windows(2) {
                let middle = ((pair[0].0 + pair[1].0) / 2.0, (pair[0].1 + pair[1].1) / 2.0);
                path.curveToPoint_controlPoint(point(&middle), point(&pair[0]));
            }
            path.lineToPoint(point(rest.last().unwrap_or(first)));
            color.color().setStroke();
            path.stroke();
        }
        Stroke::Outline {
            from,
            to,
            color,
            width,
            oval,
        } => {
            let place = between(from, to);
            let path = if *oval {
                NSBezierPath::bezierPathWithOvalInRect(place)
            } else {
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(place, 2.0, 2.0)
            };
            path.setLineWidth(*width);
            color.color().setStroke();
            path.stroke();
        }
        Stroke::Letters {
            at,
            text,
            size,
            color,
        } => letters(text, *size, *color).drawAtPoint(point(at)),
    }
}

/// Draws onto a picture that is shown `size` points large, and gives it back with as many pixels as it
/// had.
pub fn onto(picture: &[u8], size: (f64, f64), strokes: &[Stroke]) -> Option<Vec<u8>> {
    let below = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(picture))?;
    let pixels = below.representations().firstObject()?;
    let (wide, high) = (pixels.pixelsWide(), pixels.pixelsHigh());
    // SAFETY: with no planes given the bitmap makes its own, four bytes to a pixel.
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), std::ptr::null_mut(), wide, high, 8, 4, true, false, NSDeviceRGBColorSpace, 0, 0,
        )
    }?;
    let whole = NSRect::new(NSPoint::ZERO, NSSize::new(size.0, size.1));
    bitmap.setSize(whole.size);
    let canvas = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&canvas));
    below.drawInRect_fromRect_operation_fraction(
        whole,
        NSRect::ZERO,
        NSCompositingOperation::Copy,
        1.0,
    );
    let base = canvas.CGContext();
    CGContext::translate_ctm(Some(&base), 0.0, size.1);
    CGContext::scale_ctm(Some(&base), 1.0, -1.0);
    let turned = NSGraphicsContext::graphicsContextWithCGContext_flipped(&base, true);
    NSGraphicsContext::setCurrentContext(Some(&turned));
    strokes.iter().for_each(paint);
    NSGraphicsContext::restoreGraphicsState_class();
    crate::picture::png(&bitmap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Rgba;

    fn white(wide: usize, high: usize) -> Vec<u8> {
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {wide} {high}"><rect width="{wide}" height="{high}" fill="#fff"/></svg>"##
        );
        crate::thumb::png(svg.as_bytes(), wide.max(high) as f64).unwrap()
    }

    #[test]
    fn draws_where_it_was_drawn_on_the_screen() {
        let red = Rgba::hex(0xff0000);
        let strokes = [
            Stroke::Ink {
                points: vec![(2.0, 2.0), (18.0, 2.0)],
                color: red,
                width: 4.0,
            },
            Stroke::Letters {
                at: (30.0, 10.0),
                text: "█".into(),
                size: 12.0,
                color: Rgba::hex(0x0000ff),
            },
        ];
        // Twice as many pixels as points, as on a sharp screen.
        let made = onto(&white(100, 60), (50.0, 30.0), &strokes).unwrap();
        let bitmap = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&made)).unwrap();
        assert_eq!((bitmap.pixelsWide(), bitmap.pixelsHigh()), (100, 60));
        let at = |x: isize, y: isize| {
            let color = bitmap.colorAtX_y(x, y).unwrap();
            let part = |it: f64| (it * 255.0).round() as i64;
            [
                part(color.redComponent()),
                part(color.greenComponent()),
                part(color.blueComponent()),
            ]
        };
        let near = |a: [i64; 3], b: [i64; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 40);
        assert!(near(at(20, 4), [255, 0, 0]), "{:?}", at(20, 4));
        assert!(near(at(20, 56), [255, 255, 255]), "{:?}", at(20, 56));
        assert!(near(at(66, 32), [0, 0, 255]), "{:?}", at(66, 32));
    }
}
