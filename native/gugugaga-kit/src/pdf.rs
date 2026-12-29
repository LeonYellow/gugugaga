//! PDF document reader and page rasterizer backed by AppKit's `NSPDFImageRep`.

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_app_kit::{
    NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage, NSImageInterpolation,
    NSPDFImageRep,
};
use objc2_core_graphics::CGContext;
use objc2_foundation::{NSData, NSPoint, NSRect, NSSize};
use std::cell::RefCell;
use std::rc::Rc;

use crate::thumb::Thumb;

const MAX_RENDER_PIXELS: f64 = 2400.0;

pub struct PdfDoc {
    rep: RefCell<Retained<NSPDFImageRep>>,
    count: usize,
    sizes: Vec<(f64, f64)>,
}

impl PdfDoc {
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let data = NSData::with_bytes(bytes);
        let rep = NSPDFImageRep::imageRepWithData(&data)?;
        let count = rep.pageCount().max(0) as usize;
        if count == 0 {
            return None;
        }
        let mut sizes = Vec::with_capacity(count);
        for page in 0..count {
            rep.setCurrentPage(page as isize);
            let b = rep.bounds();
            let w = if b.size.width > 1.0 {
                b.size.width
            } else {
                612.0
            };
            let h = if b.size.height > 1.0 {
                b.size.height
            } else {
                792.0
            };
            sizes.push((w, h));
        }
        rep.setCurrentPage(0);
        Some(Self {
            rep: RefCell::new(rep),
            count,
            sizes,
        })
    }

    pub fn page_count(&self) -> usize {
        self.count
    }

    /// Logical page size in PDF points before rotation.
    pub fn page_size(&self, page: usize) -> (f64, f64) {
        self.sizes.get(page).copied().unwrap_or((612.0, 792.0))
    }

    /// Renders `page` (0-based) onto a white-filled 2x Retina bitmap capped at 2400 px longest side.
    pub fn render_page(&self, page: usize, max_width: f64, rotation_deg: u16) -> Option<Rc<Thumb>> {
        if page >= self.count {
            return None;
        }
        let (raw_w, raw_h) = self.page_size(page);
        let rot = (rotation_deg / 90 * 90) % 360;
        let swapped = rot == 90 || rot == 270;
        let (disp_w, disp_h) = if swapped {
            (raw_h, raw_w)
        } else {
            (raw_w, raw_h)
        };
        let target_w = max_width.max(48.0);
        let scale_pt = target_w / disp_w.max(1.0);
        let out_pt_w = disp_w * scale_pt;
        let out_pt_h = disp_h * scale_pt;
        let raw_px_w = out_pt_w * 2.0;
        let raw_px_h = out_pt_h * 2.0;
        let cap = (MAX_RENDER_PIXELS / raw_px_w.max(raw_px_h)).min(1.0);
        let px_w = (raw_px_w * cap).round().max(1.0) as isize;
        let px_h = (raw_px_h * cap).round().max(1.0) as isize;
        let draw_scale = scale_pt * 2.0 * cap;

        // SAFETY: passing null planes asks AppKit to allocate an RGBA8 backing buffer.
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(),
                std::ptr::null_mut(),
                px_w,
                px_h,
                8,
                4,
                true,
                false,
                NSDeviceRGBColorSpace,
                0,
                0,
            )
        }?;
        let canvas = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
        NSGraphicsContext::saveGraphicsState_class();
        NSGraphicsContext::setCurrentContext(Some(&canvas));
        canvas.setImageInterpolation(NSImageInterpolation::High);
        let cg = canvas.CGContext();
        CGContext::save_g_state(Some(&cg));
        CGContext::set_rgb_fill_color(Some(&cg), 1.0, 1.0, 1.0, 1.0);
        CGContext::fill_rect(
            Some(&cg),
            NSRect::new(NSPoint::ZERO, NSSize::new(px_w as f64, px_h as f64)),
        );
        // Apply rotation around the destination center so the full page fills the bitmap.
        CGContext::translate_ctm(Some(&cg), px_w as f64 / 2.0, px_h as f64 / 2.0);
        if rot != 0 {
            let radians = -(rot as f64).to_radians();
            CGContext::rotate_ctm(Some(&cg), radians);
        }
        CGContext::scale_ctm(Some(&cg), draw_scale, draw_scale);
        let draw_rect = NSRect::new(
            NSPoint::new(-raw_w / 2.0, -raw_h / 2.0),
            NSSize::new(raw_w, raw_h),
        );
        let rep = self.rep.borrow_mut();
        rep.setCurrentPage(page as isize);
        let ok = rep.drawInRect(draw_rect);
        drop(rep);
        CGContext::restore_g_state(Some(&cg));
        NSGraphicsContext::restoreGraphicsState_class();
        if !ok {
            return None;
        }
        let cg_image = bitmap.CGImage()?;
        let image = NSImage::initWithCGImage_size(
            NSImage::alloc(),
            &cg_image,
            NSSize::new(out_pt_w, out_pt_h),
        );
        Some(Rc::new(Thumb {
            image,
            width: out_pt_w,
            height: out_pt_h,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_pdf() -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.4\n");
        let s1 = "0.2 0.4 0.9 rg 0 0 200 100 re f\n";
        let s2 = "0.1 0.8 0.3 rg 0 0 200 100 re f\n";
        let objects = [
            "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n".to_owned(),
            "2 0 obj\n<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>\nendobj\n".to_owned(),
            "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>\nendobj\n".to_owned(),
            format!("4 0 obj\n<< /Length {} >>\nstream\n{s1}endstream\nendobj\n", s1.len()),
            "5 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 6 0 R >>\nendobj\n".to_owned(),
            format!("6 0 obj\n<< /Length {} >>\nstream\n{s2}endstream\nendobj\n", s2.len()),
        ];
        let mut offsets = vec![0usize];
        for obj in &objects {
            offsets.push(out.len());
            out.extend_from_slice(obj.as_bytes());
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len()).as_bytes(),
        );
        for off in &offsets[1..] {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                offsets.len()
            )
            .as_bytes(),
        );
        out
    }

    #[test]
    fn reads_and_renders_minimal_pdf() {
        let doc = PdfDoc::from_bytes(&minimal_pdf()).expect("valid minimal pdf");
        assert_eq!(doc.page_count(), 2);
        let (w, h) = doc.page_size(0);
        assert!(w > 190.0 && h > 90.0, "unexpected size {w}x{h}");
        let p0 = doc.render_page(0, 400.0, 0).expect("render page 0");
        let p1 = doc.render_page(1, 400.0, 0).expect("render page 1");
        assert!((p0.width - 400.0).abs() < 1.0);
        assert!((p0.height - 200.0).abs() < 1.0);
        let sample = |t: &Thumb| {
            let png = crate::picture::png(
                &NSBitmapImageRep::imageRepWithData(&t.image.TIFFRepresentation().expect("tiff"))
                    .expect("rep"),
            )
            .expect("png");
            let rep = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(&png)).expect("bmp");
            let c = rep.colorAtX_y(100, 50).expect("color");
            (c.redComponent(), c.greenComponent(), c.blueComponent())
        };
        let c0 = sample(&p0);
        let c1 = sample(&p1);
        assert!(
            c0.2 > 0.7 && c0.1 < 0.6,
            "page 0 should be blue, got {c0:?}"
        );
        assert!(
            c1.1 > 0.6 && c1.2 < 0.5,
            "page 1 should be green, got {c1:?}"
        );
        let rotated = doc.render_page(0, 400.0, 90).expect("render rotated");
        assert!(rotated.height > rotated.width);
    }
}
