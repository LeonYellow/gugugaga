//! PDF document reader and page rasterizer backed by Windows 10/11 built-in `Windows.Data.Pdf`.

use std::rc::Rc;
use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};

use crate::thumb::Thumb;

const MAX_RENDER_PIXELS: f64 = 2400.0;

pub struct PdfDoc {
    doc: PdfDocument,
    count: usize,
    sizes: Vec<(f64, f64)>,
}

impl PdfDoc {
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let stream = InMemoryRandomAccessStream::new().ok()?;
        let writer = DataWriter::CreateDataWriter(&stream).ok()?;
        writer.WriteBytes(bytes).ok()?;
        let _ = writer.StoreAsync().ok()?.get().ok()?;
        let _ = writer.FlushAsync().ok()?.get().ok()?;
        let _ = writer.DetachStream();
        stream.Seek(0).ok()?;

        let doc = PdfDocument::LoadFromStreamAsync(&stream).ok()?.get().ok()?;
        let count = doc.PageCount().ok()? as usize;
        if count == 0 {
            return None;
        }
        let mut sizes = Vec::with_capacity(count);
        for index in 0..count {
            let (w, h) = doc
                .GetPage(index as u32)
                .ok()
                .and_then(|page| page.Size().ok())
                .map(|sz| {
                    let w = if sz.Width > 1.0 {
                        f64::from(sz.Width)
                    } else {
                        612.0
                    };
                    let h = if sz.Height > 1.0 {
                        f64::from(sz.Height)
                    } else {
                        792.0
                    };
                    (w, h)
                })
                .unwrap_or((612.0, 792.0));
            sizes.push((w, h));
        }
        Some(Self { doc, count, sizes })
    }

    pub fn page_count(&self) -> usize {
        self.count
    }

    pub fn page_size(&self, page: usize) -> (f64, f64) {
        self.sizes.get(page).copied().unwrap_or((612.0, 792.0))
    }

    pub fn render_page(&self, page: usize, max_width: f64, rotation_deg: u16) -> Option<Rc<Thumb>> {
        if page >= self.count {
            return None;
        }
        let pdf_page = self.doc.GetPage(page as u32).ok()?;
        let (pw, ph) = self.page_size(page);
        let rot = rotation_deg % 360;
        let swapped = rot == 90 || rot == 270;
        let (eff_w, eff_h) = if swapped { (ph, pw) } else { (pw, ph) };
        let logical_w = max_width.max(64.0).min(eff_w * 2.0);
        let logical_h = (logical_w * (eff_h / eff_w)).max(64.0);
        let scale = (MAX_RENDER_PIXELS / logical_w.max(logical_h)).min(2.0);
        let dst_w = (logical_w * scale).round().clamp(1.0, MAX_RENDER_PIXELS) as u32;
        let dst_h = (logical_h * scale).round().clamp(1.0, MAX_RENDER_PIXELS) as u32;

        let out_stream = InMemoryRandomAccessStream::new().ok()?;
        let opts = PdfPageRenderOptions::new().ok()?;
        if swapped {
            opts.SetDestinationWidth(dst_h).ok()?;
            opts.SetDestinationHeight(dst_w).ok()?;
        } else {
            opts.SetDestinationWidth(dst_w).ok()?;
            opts.SetDestinationHeight(dst_h).ok()?;
        }
        pdf_page
            .RenderWithOptionsToStreamAsync(&out_stream, &opts)
            .ok()?
            .get()
            .ok()?;

        let size = out_stream.Size().ok()? as usize;
        if size == 0 {
            return None;
        }
        out_stream.Seek(0).ok()?;
        let reader = DataReader::CreateDataReader(&out_stream).ok()?;
        let _ = reader.LoadAsync(size as u32).ok()?.get().ok()?;
        let mut buf = vec![0u8; size];
        reader.ReadBytes(&mut buf).ok()?;

        let final_png = if rot == 0 {
            buf
        } else {
            let img = image::load_from_memory(&buf).ok()?;
            let rotated = match rot {
                90 => img.rotate90(),
                180 => img.rotate180(),
                270 => img.rotate270(),
                _ => img,
            };
            let mut cursor = std::io::Cursor::new(Vec::new());
            rotated
                .write_to(&mut cursor, image::ImageFormat::Png)
                .ok()?;
            cursor.into_inner()
        };

        Some(Thumb::from_rgba_png(final_png, logical_w, logical_h))
    }
}
