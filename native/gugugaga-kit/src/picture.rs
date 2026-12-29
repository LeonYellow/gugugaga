//! Pictures of views, taken without showing them on the screen.

use objc2::rc::Retained;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSColor, NSGraphicsContext, NSRectFill, NSView,
};
use objc2_foundation::NSDictionary;

pub fn png(bitmap: &NSBitmapImageRep) -> Option<Vec<u8>> {
    // SAFETY: an empty dictionary is valid for every file type.
    let data = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    };
    data.map(|it| it.to_vec())
}

/// What a view and those inside it show, on `background`. Web pages stay blank, and shadows fall
/// upwards, unlike on the screen.
pub fn of(view: &NSView, background: &NSColor) -> Option<Retained<NSBitmapImageRep>> {
    let all = view.bounds();
    let bitmap = view.bitmapImageRepForCachingDisplayInRect(all)?;
    let canvas = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&canvas));
    background.setFill();
    NSRectFill(all);
    NSGraphicsContext::restoreGraphicsState_class();
    view.cacheDisplayInRect_toBitmapImageRep(all, &bitmap);
    Some(bitmap)
}
