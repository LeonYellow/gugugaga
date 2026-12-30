//! Rasterizing vector annotation strokes onto screenshot PNGs on Windows.

use crate::element::Stroke;
use crate::theme::Rgba;
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke as SkStroke, Transform,
};

/// Estimates bounding box `(width, height)` for an annotation text label.
pub fn extent(text: &str, size: f64) -> (f64, f64) {
    let lines: Vec<&str> = text.split('\n').collect();
    let max_cols = lines
        .iter()
        .map(|line| {
            line.chars()
                .map(|c| if c.is_ascii() { 0.62 } else { 1.05 })
                .sum::<f64>()
        })
        .fold(1.0_f64, f64::max);
    let w = (max_cols * size).max(size * 0.6);
    let h = (lines.len().max(1) as f64) * size * 1.3;
    (w, h)
}

/// Draws `strokes` (in logical `size` coordinates) onto `picture` PNG bytes and returns the new PNG.
pub fn onto(picture: &[u8], size: (f64, f64), strokes: &[Stroke]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(picture).ok()?.to_rgba8();
    let (pw, ph) = img.dimensions();
    if pw == 0 || ph == 0 {
        return None;
    }
    let mut pixmap = Pixmap::new(pw, ph)?;
    // Convert straight RGBA to premultiplied RGBA for tiny-skia.
    let dst = pixmap.data_mut();
    for (src, chunk) in img.pixels().zip(dst.as_chunks_mut::<4>().0.iter_mut()) {
        let a = u16::from(src[3]);
        chunk[0] = ((u16::from(src[0]) * a + 127) / 255) as u8;
        chunk[1] = ((u16::from(src[1]) * a + 127) / 255) as u8;
        chunk[2] = ((u16::from(src[2]) * a + 127) / 255) as u8;
        chunk[3] = src[3];
    }

    let sx = if size.0 > 0.0 {
        f64::from(pw) / size.0
    } else {
        1.0
    } as f32;
    let sy = if size.1 > 0.0 {
        f64::from(ph) / size.1
    } else {
        1.0
    } as f32;
    let transform = Transform::from_scale(sx, sy);

    for stroke in strokes {
        draw_stroke(&mut pixmap, stroke, transform);
    }
    pixmap.encode_png().ok()
}

fn paint_of(color: Rgba) -> Paint<'static> {
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba8(
        color.rgb.0,
        color.rgb.1,
        color.rgb.2,
        (color.alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
    ));
    paint.anti_alias = true;
    paint
}

fn draw_stroke(pixmap: &mut Pixmap, stroke: &Stroke, transform: Transform) {
    match stroke {
        Stroke::Line {
            points,
            color,
            width,
            ..
        }
        | Stroke::Ink {
            points,
            color,
            width,
        } => {
            let Some(&(x0, y0)) = points.first() else {
                return;
            };
            let mut pb = PathBuilder::new();
            pb.move_to(x0 as f32, y0 as f32);
            for &(x, y) in &points[1..] {
                pb.line_to(x as f32, y as f32);
            }
            if let Some(path) = pb.finish() {
                let sk = SkStroke {
                    width: (*width as f32).max(1.0),
                    line_cap: LineCap::Round,
                    line_join: LineJoin::Round,
                    ..Default::default()
                };
                pixmap.stroke_path(&path, &paint_of(*color), &sk, transform, None);
            }
        }
        Stroke::Dot { at, radius, color } => {
            if let Some(path) = PathBuilder::from_circle(at.0 as f32, at.1 as f32, *radius as f32) {
                pixmap.fill_path(&path, &paint_of(*color), FillRule::Winding, transform, None);
            }
        }
        Stroke::Outline {
            from,
            to,
            color,
            width,
            oval,
        } => {
            let x = from.0.min(to.0) as f32;
            let y = from.1.min(to.1) as f32;
            let w = (to.0 - from.0).abs().max(1.0) as f32;
            let h = (to.1 - from.1).abs().max(1.0) as f32;
            let Some(rect) = tiny_skia::Rect::from_xywh(x, y, w, h) else {
                return;
            };
            let path = if *oval {
                PathBuilder::from_oval(rect)
            } else {
                Some(PathBuilder::from_rect(rect))
            };
            if let Some(path) = path {
                let sk = SkStroke {
                    width: (*width as f32).max(1.0),
                    line_join: LineJoin::Round,
                    ..Default::default()
                };
                pixmap.stroke_path(&path, &paint_of(*color), &sk, transform, None);
            }
        }
        Stroke::Letters {
            at,
            text,
            size,
            color,
        } => {
            // Render text via SVG through resvg so crisp glyphs appear in exported PNG annotations.
            let (ew, eh) = extent(text, *size);
            let escaped = text
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}"><text x="0" y="{y}" font-family="Segoe UI, sans-serif" font-size="{s}" font-weight="600" fill="{c}">{t}</text></svg>"#,
                w = (ew + 16.0).ceil(),
                h = (eh + 8.0).ceil(),
                y = (*size * 1.05),
                s = size,
                c = color.css(),
                t = escaped,
            );
            let mut opt = resvg::usvg::Options::default();
            opt.fontdb_mut().load_system_fonts();
            if let Ok(tree) = resvg::usvg::Tree::from_str(&svg, &opt) {
                let tx = Transform::from_translate(at.0 as f32, at.1 as f32).post_concat(transform);
                resvg::render(&tree, tx, &mut pixmap.as_mut());
            }
        }
    }
}
