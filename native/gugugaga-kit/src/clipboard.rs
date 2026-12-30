//! The clipboard, for text, files and pictures. Unattended runs keep their hands off the user's.

use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypeString,
};
use objc2_foundation::{NSArray, NSString, NSURL};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

static OWN: AtomicBool = AtomicBool::new(false);
static TEXT: Mutex<String> = Mutex::new(String::new());
static FILES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static PICTURE: Mutex<Option<Vec<u8>>> = Mutex::new(None);

/// From now on copies to a clipboard nobody else sees.
pub fn keep_to_ourselves() {
    OWN.store(true, Ordering::Relaxed);
}

/// Whether the process is using its isolated in-memory clipboard (background test mode).
pub fn is_isolated() -> bool {
    OWN.load(Ordering::Relaxed)
}

pub fn write(text: &str) {
    if OWN.load(Ordering::Relaxed) {
        if let (Ok(mut own), Ok(mut files), Ok(mut pic)) =
            (TEXT.lock(), FILES.lock(), PICTURE.lock())
        {
            text.clone_into(&mut own);
            files.clear();
            *pic = None;
        }
        return;
    }
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    // SAFETY: a constant string AppKit defines.
    board.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
}

pub fn read() -> String {
    if OWN.load(Ordering::Relaxed) {
        return TEXT.lock().map(|it| it.clone()).unwrap_or_default();
    }
    // SAFETY: a constant string AppKit defines.
    let text = NSPasteboard::generalPasteboard().stringForType(unsafe { NSPasteboardTypeString });
    text.map(|it| it.to_string()).unwrap_or_default()
}

/// Puts files there, which the Finder and others can paste. As text they are their paths.
pub fn write_files(paths: &[String]) {
    let text = paths.join("\n");
    if OWN.load(Ordering::Relaxed) {
        write(&text);
        if let Ok(mut own) = FILES.lock() {
            paths.clone_into(&mut own);
        }
        return;
    }
    let items = paths.iter().enumerate().map(|(at, path)| {
        let item = NSPasteboardItem::new();
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        // SAFETY: constant strings AppKit defines.
        let (file, plain) = unsafe { (NSPasteboardTypeFileURL, NSPasteboardTypeString) };
        if let Some(address) = url.absoluteString() {
            item.setString_forType(&address, file);
        }
        if at == 0 {
            item.setString_forType(&NSString::from_str(&text), plain);
        }
        ProtocolObject::from_retained(item)
    });
    let items: Vec<_> = items.collect();
    let board = NSPasteboard::generalPasteboard();
    board.clearContents();
    board.writeObjects(&NSArray::from_retained_slice(&items));
}

/// The files that are there, by path.
pub fn files() -> Vec<String> {
    if OWN.load(Ordering::Relaxed) {
        return FILES.lock().map(|it| it.clone()).unwrap_or_default();
    }
    crate::views::files(&NSPasteboard::generalPasteboard())
}

/// The picture that is there, as PNG.
pub fn picture() -> Option<Vec<u8>> {
    if OWN.load(Ordering::Relaxed) {
        return PICTURE.lock().ok().and_then(|it| it.clone());
    }
    crate::views::picture(&NSPasteboard::generalPasteboard())
}

/// Puts PNG bytes on the isolated clipboard (used by background runs so tests never touch system clipboard).
pub fn write_isolated_picture(png: &[u8]) {
    if OWN.load(Ordering::Relaxed) {
        if let (Ok(mut own), Ok(mut files), Ok(mut pic)) =
            (TEXT.lock(), FILES.lock(), PICTURE.lock())
        {
            own.clear();
            files.clear();
            *pic = Some(png.to_vec());
        }
    }
}
