//! Pictures from files, made as small as they are shown while they are read.

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::{
    NSBitmapImageRep, NSCompositingOperation, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage,
    NSImageInterpolation,
};
use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType, CFURL,
};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSData, NSPoint, NSRect, NSSize, NSString, NSURL};
use objc2_image_io::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::SystemTime;

/// So many pictures that were shown last are kept, for texts that show them again and again.
const KEPT: usize = 24;

struct Kept {
    path: String,
    longest: f64,
    changed: Option<SystemTime>,
    thumb: Option<Rc<Thumb>>,
}

thread_local! {
    static SHOWN: RefCell<Vec<Kept>> = const { RefCell::new(Vec::new()) };
}

pub struct Thumb {
    pub image: Retained<NSImage>,
    /// In points.
    pub width: f64,
    pub height: f64,
}

impl Thumb {
    /// The same as [`Self::open`], for whoever asks each time they draw.
    pub fn shown(path: &str, longest: f64) -> Option<Rc<Self>> {
        let changed = std::fs::metadata(path).and_then(|it| it.modified()).ok();
        SHOWN.with_borrow_mut(|all| {
            let known = all
                .iter()
                .position(|it| it.path == path && it.longest == longest);
            let kept = known
                .map(|at| all.remove(at))
                .filter(|it| it.changed == changed);
            let kept = kept.unwrap_or_else(|| Kept {
                path: path.to_owned(),
                longest,
                changed,
                thumb: changed.and_then(|_| Self::open(path, longest)),
            });
            let thumb = kept.thumb.clone();
            all.push(kept);
            let extra = all.len().saturating_sub(KEPT);
            all.drain(..extra);
            thumb
        })
    }

    /// Reads a picture so that neither side is longer than `longest` points on a sharp screen.
    pub fn open(path: &str, longest: f64) -> Option<Rc<Self>> {
        // ImageIO can open raster files directly. Vector drawings need the same
        // rasterization as their inline preview before the viewer can show them.
        if path
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("svg"))
        {
            return Self::read_svg(&std::fs::read(path).ok()?, longest);
        }
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let url: &CFURL = url.as_ref();
        // SAFETY: the address is a file's, and no options are given.
        Self::shrink(&*unsafe { CGImageSource::with_url(url, None) }?, longest)
    }

    /// The same for what a file holds.
    pub fn read(bytes: &[u8], longest: f64) -> Option<Rc<Self>> {
        let data = CFData::from_bytes(bytes);
        // SAFETY: no options are given.
        Self::shrink(&*unsafe { CGImageSource::with_data(&data, None) }?, longest)
    }

    /// Rasterizes SVG bytes into a crisp Retina thumbnail capped at `longest` points.
    pub fn read_svg(bytes: &[u8], longest: f64) -> Option<Rc<Self>> {
        let rendered = png(bytes, longest * 2.0)?;
        Self::read(&rendered, longest)
    }

    /// One of several pictures on a sheet: its left and top edge, its width and its height, in pixels.
    pub fn part(sheet: &[u8], [x, y, width, height]: [f64; 4]) -> Option<Rc<Self>> {
        let data = CFData::from_bytes(sheet);
        // SAFETY: no options are given, neither for the sheet nor for the picture on it.
        let whole = unsafe {
            let source = CGImageSource::with_data(&data, None)?;
            source.image_at_index(0, None)
        }?;
        let part = NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
        Self::of(&*CGImage::with_image_in_rect(Some(&whole), part)?)
    }

    fn shrink(source: &CGImageSource, longest: f64) -> Option<Rc<Self>> {
        Self::of(&*shrunk(source, 0, longest * 2.0)?)
    }

    fn of(image: &CGImage) -> Option<Rc<Self>> {
        let (width, height) = (
            CGImage::width(Some(image)) as f64 / 2.0,
            CGImage::height(Some(image)) as f64 / 2.0,
        );
        let image =
            NSImage::initWithCGImage_size(NSImage::alloc(), image, NSSize::new(width, height));
        (width > 0.0 && height > 0.0).then(|| {
            Rc::new(Self {
                image,
                width,
                height,
            })
        })
    }
}

/// One of the pictures in a file, with no side longer than so many pixels.
fn shrunk(source: &CGImageSource, at: usize, longest: f64) -> Option<CFRetained<CGImage>> {
    let pixels = CFNumber::new_f64(longest);
    // SAFETY: constant strings ImageIO defines.
    let keys: [&CFString; 3] = unsafe {
        [
            kCGImageSourceCreateThumbnailFromImageAlways,
            kCGImageSourceCreateThumbnailWithTransform,
            kCGImageSourceThumbnailMaxPixelSize,
        ]
    };
    let yes: &CFType = CFBoolean::new(true);
    let values: [&CFType; 3] = [yes, yes, &pixels];
    let options: CFRetained<CFDictionary<CFString, CFType>> =
        CFDictionary::from_slices(&keys, &values);
    // SAFETY: each option has the type its name asks for.
    unsafe { source.thumbnail_at_index(at, Some(options.as_opaque())) }
}

/// A picture in any form the system knows as a PNG, with no side longer than so many pixels. Of several
/// in one file, as icons of websites have them, the largest is taken.
pub fn png(bytes: &[u8], longest: f64) -> Option<Vec<u8>> {
    let data = CFData::from_bytes(bytes);
    // SAFETY: no options are given.
    let source = unsafe { CGImageSource::with_data(&data, None) };
    let largest = source.and_then(|source| {
        // SAFETY: the source is there.
        let count = unsafe { source.count() }.min(32);
        let all = (0..count).filter_map(|at| shrunk(&source, at, longest));
        all.max_by_key(|it| CGImage::width(Some(it)))
    });
    let largest = largest.or_else(|| {
        // Drawings have no pixels of their own.
        let drawing = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes))?;
        let (width, height) = (drawing.size().width, drawing.size().height);
        let fit = longest / width.max(height);
        if !fit.is_finite() {
            return None;
        }
        let mut place = NSRect::new(NSPoint::ZERO, NSSize::new(width * fit, height * fit));
        // SAFETY: the place is valid while this is called, and there are no hints.
        unsafe { drawing.CGImageForProposedRect_context_hints(&mut place, None, None) }
            .map(|it| it.into())
    })?;
    let bitmap = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &largest);
    let made = crate::picture::png(&bitmap)?;
    // A drawing gets as many pixels as the screen has for a point.
    let side = CGImage::width(Some(&largest)).max(CGImage::height(Some(&largest)));
    if side as f64 > longest {
        return png(&made, longest);
    }
    Some(made)
}

/// The middle of a picture as a square PNG with sides of so many pixels, and how long its shorter side
/// was.
pub fn square(bytes: &[u8], side: usize) -> Option<(Vec<u8>, usize)> {
    const LONGEST: f64 = 2048.0;
    let data = CFData::from_bytes(bytes);
    // SAFETY: no options are given.
    let source = unsafe { CGImageSource::with_data(&data, None) }?;
    let whole = shrunk(&source, 0, LONGEST)?;
    let (width, height) = (
        CGImage::width(Some(&whole)) as f64,
        CGImage::height(Some(&whole)) as f64,
    );
    let short = width.min(height);
    if short < 1.0 {
        return None;
    }
    let corner = NSPoint::new((width - short) / 2.0, (height - short) / 2.0);
    let middle = NSRect::new(corner, NSSize::new(short, short));
    let middle = CGImage::with_image_in_rect(Some(&whole), middle)?;
    let size = NSSize::new(side as f64, side as f64);
    let middle = NSImage::initWithCGImage_size(NSImage::alloc(), &middle, size);
    // SAFETY: without planes it makes room for the pixels itself, and the rest describes plain RGBA.
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), std::ptr::null_mut(), side as isize, side as isize, 8, 4, true, false,
            NSDeviceRGBColorSpace, 0, 0,
        )
    }?;
    let canvas = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&canvas));
    canvas.setImageInterpolation(NSImageInterpolation::High);
    let place = NSRect::new(NSPoint::ZERO, size);
    middle.drawInRect_fromRect_operation_fraction(
        place,
        NSRect::ZERO,
        NSCompositingOperation::Copy,
        1.0,
    );
    NSGraphicsContext::restoreGraphicsState_class();
    Some((crate::picture::png(&bitmap)?, short as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_a_picture_out_of_a_sheet() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 32"><rect width="64" height="32" fill="#f00"/></svg>"##;
        let sheet = png(svg, 64.0).unwrap();
        let part = Thumb::part(&sheet, [10.0, 4.0, 20.0, 12.0]).unwrap();
        assert_eq!((part.width, part.height), (10.0, 6.0));
        assert!(Thumb::part(b"nothing", [0.0, 0.0, 1.0, 1.0]).is_none());
    }

    #[test]
    fn makes_a_square_of_the_middle() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 30 10"><rect width="30" height="10" fill="#f00"/><rect x="10" width="10" height="10" fill="#00f"/></svg>"##;
        let wide = png(svg, 300.0).unwrap();
        let (made, short) = square(&wide, 512).unwrap();
        assert_eq!(short, 100);
        let side = |at: usize| u32::from_be_bytes(made[at..at + 4].try_into().unwrap());
        assert_eq!((side(16), side(20)), (512, 512));
        // The corner is blue already, as the red on both sides is gone.
        let bitmap = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&made)).unwrap();
        let corner = bitmap.colorAtX_y(2, 2).unwrap();
        let (red, blue) = (corner.redComponent(), corner.blueComponent());
        assert!(blue > 0.9 && red < 0.3, "{red} {blue}");
        assert!(square(b"nothing", 512).is_none());
    }

    #[test]
    fn makes_a_small_png_of_anything() {
        let size = |png: &[u8]| {
            let side = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
            (side(16), side(20))
        };
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 10"><rect width="20" height="10" fill="#f00"/></svg>"##;
        let drawn = png(svg, 64.0).unwrap();
        assert!(drawn.starts_with(b"\x89PNG"));
        assert_eq!(size(&drawn), (64, 32));
        assert_eq!(size(&png(&drawn, 16.0).unwrap()), (16, 8));
        // It never gets larger than it was.
        assert_eq!(size(&png(&drawn, 500.0).unwrap()), (64, 32));
        assert!(png(b"<html></html>", 64.0).is_none());
    }

    #[test]
    fn reads_svg_as_thumbnail() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 80 40"><rect width="80" height="40" fill="#09f"/></svg>"##;
        let thumb = Thumb::read_svg(svg, 120.0).expect("svg thumb");
        assert!(thumb.width > 0.0 && thumb.height > 0.0);
        assert!((thumb.width / thumb.height - 2.0).abs() < 0.05);
        let path = std::env::temp_dir().join(format!("gugugaga-view-{}.SVG", std::process::id()));
        std::fs::write(&path, svg).unwrap();
        let opened = Thumb::open(path.to_str().unwrap(), 120.0);
        std::fs::remove_file(path).unwrap();
        let image = opened.expect("the same file also opens in the viewer");
        assert_eq!((image.width, image.height), (thumb.width, thumb.height));
    }
}
