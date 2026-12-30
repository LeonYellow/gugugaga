//! Windows clipboard access for text, files, and images. Unattended runs stay isolated in memory.

use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};

const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

static OWN: AtomicBool = AtomicBool::new(false);
static TEXT: Mutex<String> = Mutex::new(String::new());
static FILES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static PICTURE: Mutex<Option<Vec<u8>>> = Mutex::new(None);

/// Keeps clipboard operations inside this process so unattended tests never touch the user's clipboard.
pub fn keep_to_ourselves() {
    OWN.store(true, Ordering::Relaxed);
}

/// Whether the process is using its isolated in-memory clipboard (background test mode).
#[allow(dead_code)]
pub fn is_isolated() -> bool {
    OWN.load(Ordering::Relaxed)
}

struct Guard;

impl Guard {
    fn open() -> Option<Self> {
        for _ in 0..8 {
            // SAFETY: Passing null HWND opens the system clipboard associated with the current task.
            if unsafe { OpenClipboard(null_mut() as HWND) } != 0 {
                return Some(Self);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        // SAFETY: `Guard` is only constructed after a successful `OpenClipboard`.
        unsafe { CloseClipboard() };
    }
}

fn png_format() -> u32 {
    let name: Vec<u16> = "PNG\0".encode_utf16().collect();
    // SAFETY: `name` is a valid null-terminated UTF-16 string.
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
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
    let Some(_guard) = Guard::open() else { return };
    // SAFETY: Clipboard is open via `_guard`.
    unsafe { EmptyClipboard() };
    let utf16: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = utf16.len() * std::mem::size_of::<u16>();
    // SAFETY: Allocating moveable global memory for clipboard ownership transfer.
    let mem = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes) };
    if mem.is_null() {
        return;
    }
    // SAFETY: `mem` is a valid newly allocated global handle.
    let ptr = unsafe { GlobalLock(mem) };
    if !ptr.is_null() {
        // SAFETY: `ptr` has capacity `bytes`, matching `utf16`.
        unsafe { copy_nonoverlapping(utf16.as_ptr().cast::<u8>(), ptr.cast::<u8>(), bytes) };
        // SAFETY: Paired with `GlobalLock`.
        unsafe { GlobalUnlock(mem) };
        // SAFETY: Transfers ownership of `mem` to Windows when `SetClipboardData` succeeds.
        unsafe { SetClipboardData(CF_UNICODETEXT, mem) };
    }
}

pub fn read() -> String {
    if OWN.load(Ordering::Relaxed) {
        return TEXT.lock().map(|it| it.clone()).unwrap_or_default();
    }
    let Some(_guard) = Guard::open() else {
        return String::new();
    };
    // SAFETY: Clipboard is open via `_guard`.
    let handle = unsafe { GetClipboardData(CF_UNICODETEXT) };
    if handle.is_null() {
        return String::new();
    }
    // SAFETY: `handle` is owned by the clipboard while open.
    let ptr = unsafe { GlobalLock(handle) };
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: `handle` is a valid global memory block.
    let max_u16 = unsafe { GlobalSize(handle) } / 2;
    // SAFETY: `ptr` points to at least `max_u16` `u16` values.
    let slice = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), max_u16) };
    let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    let text = String::from_utf16_lossy(&slice[..len]);
    // SAFETY: Paired with `GlobalLock`.
    unsafe { GlobalUnlock(handle) };
    text
}

pub fn write_files(paths: &[String]) {
    let text = paths.join("\n");
    if OWN.load(Ordering::Relaxed) {
        write(&text);
        if let Ok(mut own) = FILES.lock() {
            paths.clone_into(&mut own);
        }
        return;
    }
    let Some(_guard) = Guard::open() else { return };
    // SAFETY: Clipboard is open via `_guard`.
    unsafe { EmptyClipboard() };

    let mut wide: Vec<u16> = Vec::new();
    for path in paths {
        wide.extend(path.encode_utf16());
        wide.push(0);
    }
    wide.push(0);
    let header_size = std::mem::size_of::<DROPFILES>();
    let total = header_size + wide.len() * 2;
    // SAFETY: Allocating `DROPFILES` buffer for `CF_HDROP`.
    let mem = unsafe { GlobalAlloc(GMEM_MOVEABLE, total) };
    if !mem.is_null() {
        // SAFETY: `mem` is valid.
        let ptr = unsafe { GlobalLock(mem) };
        if !ptr.is_null() {
            let header = DROPFILES {
                pFiles: header_size as u32,
                pt: Default::default(),
                fNC: 0,
                fWide: 1,
            };
            // SAFETY: `ptr` has capacity `total >= header_size + wide.len() * 2`.
            unsafe {
                copy_nonoverlapping(
                    (&raw const header).cast::<u8>(),
                    ptr.cast::<u8>(),
                    header_size,
                );
                copy_nonoverlapping(
                    wide.as_ptr().cast::<u8>(),
                    ptr.cast::<u8>().add(header_size),
                    wide.len() * 2,
                );
                GlobalUnlock(mem);
                SetClipboardData(CF_HDROP, mem);
            }
        }
    }
}

pub fn files() -> Vec<String> {
    if OWN.load(Ordering::Relaxed) {
        return FILES.lock().map(|it| it.clone()).unwrap_or_default();
    }
    let Some(_guard) = Guard::open() else {
        return Vec::new();
    };
    // SAFETY: Clipboard is open via `_guard`.
    let handle = unsafe { GetClipboardData(CF_HDROP) };
    if handle.is_null() {
        return Vec::new();
    }
    let hdrop = handle as HDROP;
    // SAFETY: Querying file count from valid `HDROP`.
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, null_mut(), 0) };
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        // SAFETY: Querying length of path `i`.
        let len = unsafe { DragQueryFileW(hdrop, i, null_mut(), 0) } as usize;
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len + 1];
        // SAFETY: `buf` has capacity `len + 1`.
        let got = unsafe { DragQueryFileW(hdrop, i, buf.as_mut_ptr(), (len + 1) as u32) } as usize;
        if got > 0 {
            out.push(String::from_utf16_lossy(&buf[..got]));
        }
    }
    out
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

pub fn picture() -> Option<Vec<u8>> {
    if OWN.load(Ordering::Relaxed) {
        return PICTURE.lock().ok().and_then(|it| it.clone());
    }
    let _guard = Guard::open()?;
    let png_fmt = png_format();
    if png_fmt != 0 {
        // SAFETY: Clipboard is open via `_guard`.
        let handle = unsafe { GetClipboardData(png_fmt) };
        if !handle.is_null() {
            // SAFETY: Locking valid global handle.
            let ptr = unsafe { GlobalLock(handle) };
            if !ptr.is_null() {
                // SAFETY: Reading clipboard PNG bytes.
                let size = unsafe { GlobalSize(handle) };
                // SAFETY: `ptr` points to `size` bytes.
                let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) }.to_vec();
                // SAFETY: Paired with `GlobalLock`.
                unsafe { GlobalUnlock(handle) };
                if !bytes.is_empty() {
                    return Some(bytes);
                }
            }
        }
    }
    // Fallback to CF_DIB / CF_DIBV5 -> BMP -> PNG via `image`.
    for fmt in [CF_DIB, CF_DIBV5] {
        // SAFETY: Clipboard is open via `_guard`.
        let handle = unsafe { GetClipboardData(fmt) };
        if handle.is_null() {
            continue;
        }
        // SAFETY: Locking valid global handle.
        let ptr = unsafe { GlobalLock(handle) };
        if ptr.is_null() {
            continue;
        }
        // SAFETY: Querying size of global block.
        let size = unsafe { GlobalSize(handle) };
        // SAFETY: Reading `size` bytes from locked DIB memory.
        let dib = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size) }.to_vec();
        // SAFETY: Paired with `GlobalLock`.
        unsafe { GlobalUnlock(handle) };
        if let Some(png) = dib_to_png(&dib) {
            return Some(png);
        }
    }
    None
}

/// Wraps a Windows `CF_DIB` / `CF_DIBV5` payload with a 14-byte `BITMAPFILEHEADER` and encodes it as PNG.
pub fn dib_to_png(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(dib[0..4].try_into().ok()?);
    let bpp = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let colors_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);
    let palette_bytes = if bpp <= 8 {
        let count = if colors_used > 0 {
            colors_used
        } else {
            1u32 << bpp
        };
        count * 4
    } else if compression == 3 && header_size == 40 {
        12
    } else {
        0
    };
    let pixel_offset = 14u32.checked_add(header_size)?.checked_add(palette_bytes)?;
    let file_size = 14u32.checked_add(dib.len() as u32)?;
    let mut bmp = Vec::with_capacity(file_size as usize);
    bmp.extend_from_slice(b"BM");
    bmp.extend_from_slice(&file_size.to_le_bytes());
    bmp.extend_from_slice(&0u32.to_le_bytes());
    bmp.extend_from_slice(&pixel_offset.to_le_bytes());
    bmp.extend_from_slice(dib);
    let mut img = image::load_from_memory_with_format(&bmp, image::ImageFormat::Bmp).ok()?;
    // Windows GDI 32-bit BI_RGB screenshots often leave every pixel's alpha byte as 0; make them opaque.
    if bpp == 32 {
        let mut rgba = img.to_rgba8();
        if rgba.pixels().all(|p| p.0[3] == 0) {
            for p in rgba.pixels_mut() {
                p.0[3] = 255;
            }
            img = image::DynamicImage::ImageRgba8(rgba);
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(out.into_inner())
}
