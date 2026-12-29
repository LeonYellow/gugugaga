//! The system clipboard.

use base64::{engine::general_purpose::STANDARD, Engine};
use objc2::rc::Retained;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardType,
    NSPasteboardTypeFileURL, NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeRTF,
    NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSData, NSDictionary, NSString, NSURL};
use serde_json::{json, Value};

/// Everything the backend may ask for, as one JSON object.
fn read(board: &NSPasteboard) -> Value {
    let text = |kind: &NSPasteboardType| board.stringForType(kind).map(|it| it.to_string());
    // SAFETY: these are constant strings AppKit defines.
    let (plain, html, rtf, png, tiff, file) = unsafe {
        (
            NSPasteboardTypeString,
            NSPasteboardTypeHTML,
            NSPasteboardTypeRTF,
            NSPasteboardTypePNG,
            NSPasteboardTypeTIFF,
            NSPasteboardTypeFileURL,
        )
    };
    let image = board
        .dataForType(png)
        .or_else(|| board.dataForType(tiff).and_then(|data| to_png(&data)));
    let files: Vec<String> = board
        .pasteboardItems()
        .into_iter()
        .flatten()
        .filter_map(|item| item.stringForType(file))
        .filter_map(|url| NSURL::URLWithString(&url)?.path().map(|it| it.to_string()))
        .collect();
    let types: Vec<String> = board
        .types()
        .into_iter()
        .flatten()
        .map(|kind| kind.to_string())
        .collect();
    json!({
        "change": board.changeCount(),
        "types": types,
        "text": text(plain),
        "html": text(html),
        "rtf": text(rtf),
        "files": files,
        "png": image.map(|data| STANDARD.encode(data.to_vec())),
    })
}

pub fn handle(op: &str, message: &Value, background: bool) -> Option<Value> {
    // What the user last copied is none of an unattended run's business, nor its to replace.
    let board = if background {
        NSPasteboard::pasteboardWithName(&NSString::from_str("gugugaga-unattended"))
    } else {
        NSPasteboard::generalPasteboard()
    };
    match op {
        "clipboard.read" => return Some(read(&board)),
        "clipboard.write" => {
            board.clearContents();
            // SAFETY: these are constant strings AppKit defines.
            let kinds = unsafe {
                [
                    ("text", NSPasteboardTypeString),
                    ("html", NSPasteboardTypeHTML),
                    ("rtf", NSPasteboardTypeRTF),
                ]
            };
            for (name, kind) in kinds {
                if let Some(text) = message[name].as_str() {
                    board.setString_forType(&NSString::from_str(text), kind);
                }
            }
            if let Some(png) = message["png"]
                .as_str()
                .and_then(|it| STANDARD.decode(it).ok())
            {
                // SAFETY: a constant string AppKit defines.
                board.setData_forType(Some(&NSData::with_bytes(&png)), unsafe {
                    NSPasteboardTypePNG
                });
            }
        }
        _ => {}
    }
    Some(Value::Null)
}

fn to_png(tiff: &NSData) -> Option<Retained<NSData>> {
    let bitmap = NSBitmapImageRep::imageRepWithData(tiff)?;
    // SAFETY: an empty property dictionary is valid for every file type.
    unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
}
