//! The system clipboard.

use serde_json::Value;

#[cfg(target_os = "macos")]
mod imp {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardType,
        NSPasteboardTypeFileURL, NSPasteboardTypeHTML, NSPasteboardTypePNG, NSPasteboardTypeRTF,
        NSPasteboardTypeString, NSPasteboardTypeTIFF,
    };
    use objc2_foundation::{NSData, NSDictionary, NSString, NSURL};
    use serde_json::{json, Value};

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
                    if background {
                        gugugaga_kit::clipboard::write_isolated_picture(&png);
                    }
                    // SAFETY: a constant string AppKit defines.
                    board.setData_forType(Some(&NSData::with_bytes(&png)), unsafe {
                        NSPasteboardTypePNG
                    });
                } else if background {
                    if let Some(text) = message["text"].as_str() {
                        gugugaga_kit::clipboard::write(text);
                    }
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
            bitmap.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            )
        }
    }
}

#[cfg(windows)]
mod imp {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde_json::{json, Value};
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

    const CF_DIB: u32 = 8;
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;

    #[derive(Default)]
    struct Shadow {
        change: u64,
        text: Option<String>,
        html: Option<String>,
        rtf: Option<String>,
        png: Option<String>,
    }

    fn shadow() -> &'static Mutex<Shadow> {
        static SHADOW: OnceLock<Mutex<Shadow>> = OnceLock::new();
        SHADOW.get_or_init(Mutex::default)
    }

    fn format_id(name: &str) -> u32 {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is NUL-terminated UTF-16.
        unsafe { RegisterClipboardFormatW(wide.as_ptr()) }
    }

    fn read_bytes(fmt: u32) -> Option<Vec<u8>> {
        // SAFETY: caller holds `OpenClipboard`.
        unsafe {
            let h = GetClipboardData(fmt);
            if h.is_null() {
                return None;
            }
            let size = GlobalSize(h);
            if size == 0 {
                return None;
            }
            let ptr = GlobalLock(h);
            if ptr.is_null() {
                return None;
            }
            let out = std::slice::from_raw_parts(ptr.cast::<u8>(), size).to_vec();
            let _ = GlobalUnlock(h);
            Some(out)
        }
    }

    fn write_bytes(fmt: u32, bytes: &[u8]) {
        // SAFETY: caller holds `OpenClipboard`; Win32 takes ownership of `h` on `SetClipboardData` success.
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if h.is_null() {
                return;
            }
            let ptr = GlobalLock(h);
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
                let _ = GlobalUnlock(h);
                let _ = SetClipboardData(fmt, h);
            }
        }
    }

    fn read_system() -> Value {
        let mut types = Vec::new();
        let mut text: Option<String> = None;
        let mut html: Option<String> = None;
        let mut rtf: Option<String> = None;
        let mut files: Vec<String> = Vec::new();
        let mut png: Option<String> = None;
        // SAFETY: standard Win32 clipboard sequence.
        let change = unsafe { GetClipboardSequenceNumber() } as i64;
        // SAFETY: balanced OpenClipboard / CloseClipboard pair.
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            if let Some(raw) = read_bytes(CF_UNICODETEXT) {
                let units: Vec<u16> = raw
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&p| u16::from_le_bytes(p))
                    .take_while(|&u| u != 0)
                    .collect();
                text = Some(String::from_utf16_lossy(&units));
                types.push("text/plain".to_owned());
            }
            let html_fmt = format_id("HTML Format");
            if let Some(raw) = read_bytes(html_fmt) {
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                html = Some(String::from_utf8_lossy(&raw[..end]).into_owned());
                types.push("text/html".to_owned());
            }
            let rtf_fmt = format_id("Rich Text Format");
            if let Some(raw) = read_bytes(rtf_fmt) {
                let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
                rtf = Some(String::from_utf8_lossy(&raw[..end]).into_owned());
                types.push("text/rtf".to_owned());
            }
            // SAFETY: querying HDROP count and paths while clipboard is open.
            unsafe {
                let h = GetClipboardData(CF_HDROP);
                if !h.is_null() {
                    let hdrop = h as HDROP;
                    let count = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0);
                    for i in 0..count {
                        let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
                        if len > 0 {
                            let mut buf = vec![0u16; len as usize + 1];
                            let got = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), buf.len() as u32);
                            if got > 0 {
                                files.push(String::from_utf16_lossy(&buf[..got as usize]));
                            }
                        }
                    }
                    if !files.is_empty() {
                        types.push("files".to_owned());
                    }
                }
            }
            let png_fmt = format_id("PNG");
            if let Some(raw) = read_bytes(png_fmt) {
                png = Some(STANDARD.encode(&raw));
                types.push("image/png".to_owned());
            } else if let Some(dib) = read_bytes(CF_DIB) {
                if let Some(encoded) = dib_to_png(&dib) {
                    png = Some(STANDARD.encode(&encoded));
                    types.push("image/png".to_owned());
                }
            }
            // SAFETY: closing clipboard opened above.
            unsafe {
                let _ = CloseClipboard();
            }
        }
        json!({
            "change": change,
            "types": types,
            "text": text,
            "html": html,
            "rtf": rtf,
            "files": files,
            "png": png,
        })
    }

    fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
        if dib.len() < 40 {
            return None;
        }
        let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
        let width = i32::from_le_bytes(dib[4..8].try_into().ok()?);
        let height = i32::from_le_bytes(dib[8..12].try_into().ok()?);
        let bpp = u16::from_le_bytes(dib[14..16].try_into().ok()?);
        let comp = u32::from_le_bytes(dib[16..20].try_into().ok()?);
        if width <= 0 || height == 0 || (bpp != 24 && bpp != 32) || (comp != 0 && comp != 3) {
            return None;
        }
        let w = width as usize;
        let h = height.unsigned_abs() as usize;
        let top_down = height < 0;
        let mask_extra = if comp == 3 && header_size == 40 {
            12
        } else {
            0
        };
        let offset = header_size + mask_extra;
        let stride = (w * bpp as usize).div_ceil(32) * 4;
        if dib.len() < offset + stride * h {
            return None;
        }
        let mut rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            let src_y = if top_down { y } else { h - 1 - y };
            let row = &dib[offset + src_y * stride..offset + (src_y + 1) * stride];
            for x in 0..w {
                let dst = (y * w + x) * 4;
                if bpp == 32 {
                    let b = row[x * 4];
                    let g = row[x * 4 + 1];
                    let r = row[x * 4 + 2];
                    let a = row[x * 4 + 3];
                    rgba[dst] = r;
                    rgba[dst + 1] = g;
                    rgba[dst + 2] = b;
                    rgba[dst + 3] = if a == 0 { 255 } else { a };
                } else {
                    rgba[dst] = row[x * 3 + 2];
                    rgba[dst + 1] = row[x * 3 + 1];
                    rgba[dst + 2] = row[x * 3];
                    rgba[dst + 3] = 255;
                }
            }
        }
        let mut out = Vec::new();
        let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
        drop(writer);
        Some(out)
    }

    /// Converts PNG bytes to a 32-bit top-down Windows `CF_DIB` (`BITMAPINFOHEADER` + BGRA)
    /// so external Windows apps (WeChat, Feishu, Paint, Chrome/WebView2) can paste copied images.
    fn png_to_dib(png_bytes: &[u8]) -> Option<Vec<u8>> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0u8; reader.output_buffer_size()?];
        let info = reader.next_frame(&mut buf).ok()?;
        let src = &buf[..info.buffer_size()];
        let w = info.width as usize;
        let h = info.height as usize;
        if w == 0 || h == 0 {
            return None;
        }
        let mut dib = Vec::with_capacity(40 + w * h * 4);
        dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
        dib.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
        dib.extend_from_slice(&(-(h as i32)).to_le_bytes()); // biHeight (negative = top-down)
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
        dib.extend_from_slice(&((w * h * 4) as u32).to_le_bytes()); // biSizeImage
        dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
        dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
        match info.color_type {
            png::ColorType::Rgba => {
                for px in src.as_chunks::<4>().0 {
                    dib.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
            }
            png::ColorType::Rgb => {
                for px in src.as_chunks::<3>().0 {
                    dib.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            png::ColorType::GrayscaleAlpha => {
                for px in src.as_chunks::<2>().0 {
                    dib.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
                }
            }
            png::ColorType::Grayscale => {
                for &g in src {
                    dib.extend_from_slice(&[g, g, g, 255]);
                }
            }
            _ => return None,
        }
        Some(dib)
    }

    pub fn handle(op: &str, message: &Value, background: bool) -> Option<Value> {
        if background {
            let mut st = crate::host::lock(shadow());
            return match op {
                "clipboard.read" => {
                    let mut types = Vec::new();
                    if st.text.is_some() {
                        types.push("text/plain");
                    }
                    if st.html.is_some() {
                        types.push("text/html");
                    }
                    if st.png.is_some() {
                        types.push("image/png");
                    }
                    Some(json!({
                        "change": st.change,
                        "types": types,
                        "text": st.text,
                        "html": st.html,
                        "rtf": st.rtf,
                        "files": [],
                        "png": st.png,
                    }))
                }
                "clipboard.write" => {
                    st.change += 1;
                    st.text = message["text"].as_str().map(str::to_owned);
                    st.html = message["html"].as_str().map(str::to_owned);
                    st.rtf = message["rtf"].as_str().map(str::to_owned);
                    st.png = message["png"].as_str().map(str::to_owned);
                    if let Some(png) = st.png.as_deref().and_then(|it| STANDARD.decode(it).ok()) {
                        gugugaga_kit::clipboard::write_isolated_picture(&png);
                    } else if let Some(text) = st.text.as_deref() {
                        gugugaga_kit::clipboard::write(text);
                    }
                    Some(Value::Null)
                }
                _ => Some(Value::Null),
            };
        }
        match op {
            "clipboard.read" => Some(read_system()),
            "clipboard.write" => {
                // SAFETY: balanced OpenClipboard / CloseClipboard pair.
                if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                    // SAFETY: clearing before setting new formats.
                    unsafe {
                        let _ = EmptyClipboard();
                    }
                    if let Some(text) = message["text"].as_str() {
                        let mut bytes = Vec::with_capacity((text.len() + 1) * 2);
                        for u in text.encode_utf16().chain(std::iter::once(0)) {
                            bytes.extend_from_slice(&u.to_le_bytes());
                        }
                        write_bytes(CF_UNICODETEXT, &bytes);
                    }
                    if let Some(html) = message["html"].as_str() {
                        let framed = if html.starts_with("Version:") {
                            html.to_owned()
                        } else {
                            let pre = "<html><body><!--StartFragment-->";
                            let suf = "<!--EndFragment--></body></html>";
                            let full = format!("{pre}{html}{suf}");
                            let start_html = 105usize;
                            let start_frag = start_html + pre.len();
                            let end_frag = start_frag + html.len();
                            let end_html = start_html + full.len();
                            format!(
                                "Version:0.9\r\nStartHTML:{start_html:010}\r\nEndHTML:{end_html:010}\r\nStartFragment:{start_frag:010}\r\nEndFragment:{end_frag:010}\r\n{full}"
                            )
                        };
                        let mut bytes = framed.into_bytes();
                        bytes.push(0);
                        write_bytes(format_id("HTML Format"), &bytes);
                    }
                    if let Some(rtf) = message["rtf"].as_str() {
                        let mut bytes = rtf.as_bytes().to_vec();
                        bytes.push(0);
                        write_bytes(format_id("Rich Text Format"), &bytes);
                    }
                    if let Some(png) = message["png"]
                        .as_str()
                        .and_then(|it| STANDARD.decode(it).ok())
                    {
                        write_bytes(format_id("PNG"), &png);
                        if let Some(dib) = png_to_dib(&png) {
                            write_bytes(CF_DIB, &dib);
                        }
                    }
                    // SAFETY: closing clipboard opened above.
                    unsafe {
                        let _ = CloseClipboard();
                    }
                }
                Some(Value::Null)
            }
            _ => Some(Value::Null),
        }
    }
}

pub fn handle(op: &str, message: &Value, background: bool) -> Option<Value> {
    imp::handle(op, message, background)
}
