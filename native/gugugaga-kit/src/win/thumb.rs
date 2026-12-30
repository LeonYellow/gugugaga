//! Image decoding, SVG rasterization, cropping, and thumbnail caching on Windows.

use base64::{engine::general_purpose::STANDARD, Engine};
use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageEncoder};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::SystemTime;

const KEPT: usize = 24;
const SHEET_CACHE_MAX: usize = 32;

type SheetKey = (usize, usize, [u8; 8], [u8; 8]);

struct Kept {
    path: String,
    longest: f64,
    changed: Option<SystemTime>,
    thumb: Option<Rc<Thumb>>,
}

thread_local! {
    static SHOWN: RefCell<Vec<Kept>> = const { RefCell::new(Vec::new()) };
    static SHEETS: RefCell<HashMap<SheetKey, Rc<DynamicImage>>> = RefCell::new(HashMap::new());
}

pub struct Thumb {
    pub png_bytes: Vec<u8>,
    pub data_url: String,
    /// Dimensions in logical UI points.
    pub width: f64,
    pub height: f64,
}

impl Thumb {
    fn from_png(png_bytes: Vec<u8>, width: f64, height: f64) -> Rc<Self> {
        let data_url = format!("data:image/png;base64,{}", STANDARD.encode(&png_bytes));
        Rc::new(Self {
            png_bytes,
            data_url,
            width,
            height,
        })
    }

    pub fn from_rgba_png(png_bytes: Vec<u8>, width: f64, height: f64) -> Rc<Self> {
        Self::from_png(png_bytes, width, height)
    }

    /// Cached version of [`Self::open`] for repeated draws of the same file.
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
                thumb: Self::open(path, longest),
            });
            let thumb = kept.thumb.clone();
            all.insert(0, kept);
            all.truncate(KEPT);
            thumb
        })
    }

    pub fn open(path: &str, longest: f64) -> Option<Rc<Self>> {
        let bytes = std::fs::read(path).ok()?;
        if path.to_ascii_lowercase().ends_with(".svg") {
            Self::read_svg(&bytes, longest)
        } else {
            Self::read(&bytes, longest)
        }
    }

    pub fn read(bytes: &[u8], longest: f64) -> Option<Rc<Self>> {
        if looks_like_svg(bytes) {
            return Self::read_svg(bytes, longest);
        }
        let img = image::load_from_memory(bytes).ok()?;
        let (w, h) = img.dimensions();
        if w == 0 || h == 0 {
            return None;
        }
        let max_px = (longest * 2.0).max(1.0);
        let scale = (max_px / f64::from(w.max(h))).min(1.0);
        let out_w = (f64::from(w) * scale).round().max(1.0) as u32;
        let out_h = (f64::from(h) * scale).round().max(1.0) as u32;
        let resized = if out_w == w && out_h == h {
            img
        } else {
            img.resize_exact(out_w, out_h, FilterType::Lanczos3)
        };
        let encoded = encode_png(&resized)?;
        let logical_scale = (longest / f64::from(w.max(h))).min(1.0);
        Some(Self::from_png(
            encoded,
            (f64::from(w) * logical_scale).max(1.0),
            (f64::from(h) * logical_scale).max(1.0),
        ))
    }

    pub fn read_svg(bytes: &[u8], longest: f64) -> Option<Rc<Self>> {
        let opt = resvg::usvg::Options::default();
        let tree = resvg::usvg::Tree::from_data(bytes, &opt).ok()?;
        let size = tree.size();
        let (sw, sh) = (f64::from(size.width()), f64::from(size.height()));
        if sw <= 0.0 || sh <= 0.0 {
            return None;
        }
        let logical_scale = longest / sw.max(sh);
        let lw = (sw * logical_scale).max(1.0);
        let lh = (sh * logical_scale).max(1.0);
        let pw = (lw * 2.0).round().clamp(1.0, 2048.0) as u32;
        let ph = (lh * 2.0).round().clamp(1.0, 2048.0) as u32;
        let mut pixmap = tiny_skia::Pixmap::new(pw, ph)?;
        let sx = pw as f32 / size.width();
        let sy = ph as f32 / size.height();
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(sx, sy),
            &mut pixmap.as_mut(),
        );
        let png_bytes = pixmap.encode_png().ok()?;
        Some(Self::from_png(png_bytes, lw, lh))
    }

    /// Crops `[x, y, width, height]` from an image sprite sheet.
    pub fn part(sheet: &[u8], [x, y, width, height]: [f64; 4]) -> Option<Rc<Self>> {
        let img = decoded_sheet(sheet)?;
        let (sw, sh) = img.dimensions();
        let cx = (x.max(0.0) as u32).min(sw.saturating_sub(1));
        let cy = (y.max(0.0) as u32).min(sh.saturating_sub(1));
        let cw = (width.round().max(1.0) as u32).min(sw.saturating_sub(cx));
        let ch = (height.round().max(1.0) as u32).min(sh.saturating_sub(cy));
        if cw == 0 || ch == 0 {
            return None;
        }
        let cropped = img.crop_imm(cx, cy, cw, ch);
        let encoded = encode_png(&cropped)?;
        Some(Self::from_png(encoded, width.max(1.0), height.max(1.0)))
    }
}

fn sheet_key(sheet: &[u8]) -> SheetKey {
    let mut head = [0u8; 8];
    let mut tail = [0u8; 8];
    let n = sheet.len();
    let take = n.min(8);
    head[..take].copy_from_slice(&sheet[..take]);
    tail[..take].copy_from_slice(&sheet[n - take..]);
    (sheet.as_ptr() as usize, n, head, tail)
}

fn decoded_sheet(sheet: &[u8]) -> Option<Rc<DynamicImage>> {
    let key = sheet_key(sheet);
    if let Some(hit) = SHEETS.with_borrow(|cache| cache.get(&key).cloned()) {
        return Some(hit);
    }
    let decoded = Rc::new(image::load_from_memory(sheet).ok()?);
    SHEETS.with_borrow_mut(|cache| {
        if cache.len() >= SHEET_CACHE_MAX {
            cache.clear();
        }
        cache.insert(key, Rc::clone(&decoded));
    });
    Some(decoded)
}

/// Scales an image or SVG to fit `longest` pixels on its longest side and returns PNG bytes.
pub fn png(bytes: &[u8], longest: f64) -> Option<Vec<u8>> {
    if looks_like_svg(bytes) {
        return Thumb::read_svg(bytes, longest / 2.0).map(|t| t.png_bytes.clone());
    }
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let scale = (longest / f64::from(w.max(h))).min(1.0);
    let out_w = (f64::from(w) * scale).round().max(1.0) as u32;
    let out_h = (f64::from(h) * scale).round().max(1.0) as u32;
    let resized = if out_w == w && out_h == h {
        img
    } else {
        img.resize_exact(out_w, out_h, FilterType::Lanczos3)
    };
    encode_png(&resized)
}

/// Center-crops an image into a square PNG at most `side x side` and returns `(png_bytes, out_side)`.
pub fn square(bytes: &[u8], side: usize) -> Option<(Vec<u8>, usize)> {
    let side = side.max(1) as u32;
    let img = if looks_like_svg(bytes) {
        let thumb = Thumb::read_svg(bytes, f64::from(side) / 2.0)?;
        image::load_from_memory(&thumb.png_bytes).ok()?
    } else {
        image::load_from_memory(bytes).ok()?
    };
    let (w, h) = img.dimensions();
    let crop_side = w.min(h);
    if crop_side == 0 {
        return None;
    }
    let x = (w - crop_side) / 2;
    let y = (h - crop_side) / 2;
    let cropped = img.crop_imm(x, y, crop_side, crop_side);
    let out_side = crop_side.min(side);
    let out = if crop_side == out_side {
        cropped
    } else {
        cropped.resize_exact(out_side, out_side, FilterType::Lanczos3)
    };
    let encoded = encode_png(&out)?;
    Some((encoded, out_side as usize))
}

fn encode_png(img: &DynamicImage) -> Option<Vec<u8>> {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = Vec::new();
    let encoder =
        PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilterType::NoFilter);
    encoder
        .write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(out)
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = std::str::from_utf8(&bytes[..bytes.len().min(512)]).unwrap_or("");
    let trimmed = head.trim_start();
    trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && trimmed.contains("<svg"))
}
