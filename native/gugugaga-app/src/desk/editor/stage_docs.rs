//! Batch 4 Rich Document Stage, Presentation Slides Mode, Local Multi-Dimensional Table (`多维表格`
//! with 13 column types & Grid/Kanban views), Office (`.docx`/`.xlsx`/`.pptx`) & 3D (`.gltf`/`.glb`)
//! native readers, and Document Multi-Version History (`v1..vN`, Compare, `定稿 ★`).

use gugugaga_kit::element::*;
use serde_json::Value;
use std::collections::HashMap;

use super::{is_markdown, Document};
use crate::backend::now;
use crate::desk::chat::page::moment;
use crate::desk::parts::*;
use crate::desk::Desk;

/// Reading width preset for Rich Document Stage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DocWidth {
    #[default]
    Standard,
    Wide,
    Full,
}

impl DocWidth {
    pub fn px(self) -> f64 {
        match self {
            Self::Standard => 780.0,
            Self::Wide => 1040.0,
            Self::Full => 3200.0,
        }
    }
}

/// A saved version snapshot of a document or image (`v1..vN`) persisted on disk via `docVersions:*`.
#[derive(Clone, Debug)]
pub struct DocVersion {
    pub id: String,
    pub label: String,
    pub at: u64,
    pub content: String,
    pub is_binary: bool,
    pub finalized: bool,
    pub final_note: String,
}

/// Interactive per-app Document Stage state (blocks, tables, slides, persisted versions, image compare, 3D raycast).
#[derive(Default)]
pub struct DocStageState {
    pub width: DocWidth,
    pub serif: bool,
    pub focus_mode: bool,
    pub blocks: super::block_doc::BlockDocState,
    pub tables: super::multitable::MultiTableState,
    /// When `Some((path, slide_index))`, the document renders in fullscreen Presentation Slides Mode.
    pub slides: Option<(String, usize)>,
    /// Disk-persisted multi-version history keyed by file path.
    pub versions: HashMap<String, Vec<DocVersion>>,
    /// Stale-after-final warnings keyed by file path: `(final_label, edits_since_final)`.
    pub stale_finals: HashMap<String, (String, usize)>,
    /// Open version history / compare drawer for a document path.
    pub history_open: Option<String>,
    /// Primary version ID being compared (`compare_vid` vs live or vs `compare_base_vid`).
    pub compare_vid: Option<String>,
    /// Optional second version ID for `vA vs vB` comparison.
    pub compare_base_vid: Option<String>,
    /// Cached payload paths / text content fetched from `docVersions:read`.
    pub version_texts: HashMap<(String, String), String>,
    /// Active image Before/After split slider state per image path: `(old_payload_path, old_label, split_ratio)`.
    pub image_compare: HashMap<String, (String, String, f64)>,
    /// Latest real WebGL2 raycast surface hit per `.gltf`/`.glb` file: `(node, material, localPos, normal)`.
    pub last_3d_pick: HashMap<String, (String, String, [f32; 3], [f32; 3])>,
}

/// Checks if a file is an Office OOXML document (`.docx`, `.xlsx`, `.pptx`).
pub fn is_office(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    matches!(ext.as_str(), "docx" | "xlsx" | "pptx")
}

/// Checks if a file is a 3D glTF / GLB model.
pub fn is_3d_model(path: &str) -> bool {
    let ext = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    matches!(ext.as_str(), "gltf" | "glb")
}

/// Extracts readable text sections from `.docx`, `.xlsx`, or `.pptx` OOXML ZIP containers.
pub fn extract_office_preview(path: &str) -> Result<(String, Vec<String>), String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    let ext = path.rsplit('.').next().unwrap_or_default().to_lowercase();
    let entries = read_zip_entries(&bytes)?;
    let strip_xml = |xml: &str| -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut in_tag = false;
        let mut tag_buf = String::new();
        for ch in xml.chars() {
            if ch == '<' {
                in_tag = true;
                tag_buf.clear();
            } else if ch == '>' {
                in_tag = false;
                if tag_buf.starts_with("/w:p")
                    || tag_buf.starts_with("/a:p")
                    || tag_buf.starts_with("/row")
                    || tag_buf.starts_with("/si")
                {
                    let trimmed = cur.trim();
                    if !trimmed.is_empty() {
                        out.push(
                            trimmed
                                .replace("&amp;", "&")
                                .replace("&lt;", "<")
                                .replace("&gt;", ">")
                                .replace("&quot;", "\""),
                        );
                    }
                    cur.clear();
                } else if tag_buf.starts_with("/c") {
                    cur.push_str("  |  ");
                }
            } else if in_tag {
                tag_buf.push(ch);
            } else {
                cur.push(ch);
            }
        }
        let trimmed = cur.trim();
        if !trimmed.is_empty() {
            out.push(trimmed.to_owned());
        }
        out
    };

    match ext.as_str() {
        "docx" => {
            let xml = entries
                .iter()
                .find(|(n, _)| n == "word/document.xml")
                .map(|(_, d)| String::from_utf8_lossy(d).into_owned())
                .ok_or("Not a valid DOCX archive")?;
            Ok(("Word Document (.docx)".into(), strip_xml(&xml)))
        }
        "xlsx" => {
            let mut rows = Vec::new();
            if let Some((_, d)) = entries.iter().find(|(n, _)| n == "xl/sharedStrings.xml") {
                rows.extend(strip_xml(&String::from_utf8_lossy(d)));
            }
            for (n, d) in &entries {
                if n.starts_with("xl/worksheets/sheet") && n.ends_with(".xml") {
                    rows.push(format!("--- {n} ---"));
                    rows.extend(strip_xml(&String::from_utf8_lossy(d)).into_iter().take(100));
                }
            }
            Ok(("Excel Workbook (.xlsx)".into(), rows))
        }
        "pptx" => {
            let mut slides: Vec<(&String, &Vec<u8>)> = entries
                .iter()
                .filter(|(n, _)| n.starts_with("ppt/slides/slide") && n.ends_with(".xml"))
                .map(|(n, d)| (n, d))
                .collect();
            slides.sort_by(|a, b| a.0.cmp(b.0));
            let mut lines = Vec::new();
            for (idx, (_, d)) in slides.iter().enumerate() {
                lines.push(format!("Slide {}", idx + 1));
                lines.extend(strip_xml(&String::from_utf8_lossy(d)));
            }
            Ok(("PowerPoint Deck (.pptx)".into(), lines))
        }
        _ => Err("Unsupported office format".into()),
    }
}

/// Minimal pure-Rust ZIP reader supporting STORE (0) and DEFLATE (8 via `flate2`) entries.
fn read_zip_entries(data: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 30 <= data.len() {
        if &data[i..i + 4] != b"PK\x03\x04" {
            // Scan forward for next local file header if data descriptor existed.
            if let Some(rel) = data[i + 1..].windows(4).position(|w| w == b"PK\x03\x04") {
                i = i + 1 + rel;
                continue;
            }
            break;
        }
        let method = u16::from_le_bytes([data[i + 8], data[i + 9]]);
        let comp_size =
            u32::from_le_bytes([data[i + 18], data[i + 19], data[i + 20], data[i + 21]]) as usize;
        let name_len = u16::from_le_bytes([data[i + 26], data[i + 27]]) as usize;
        let extra_len = u16::from_le_bytes([data[i + 28], data[i + 29]]) as usize;
        let name_start = i + 30;
        let data_start = name_start + name_len + extra_len;
        if data_start > data.len() {
            break;
        }
        let name = String::from_utf8_lossy(&data[name_start..name_start + name_len]).into_owned();
        let data_end = if comp_size > 0 && data_start + comp_size <= data.len() {
            data_start + comp_size
        } else {
            data[data_start..]
                .windows(4)
                .position(|w| w == b"PK\x03\x04" || w == b"PK\x01\x02" || w == b"PK\x07\x08")
                .map_or(data.len(), |rel| data_start + rel)
        };
        let slice = &data[data_start..data_end];
        if method == 0 {
            out.push((name, slice.to_vec()));
        } else if method == 8 {
            if let Some(buf) = inflate_raw_deflate(slice) {
                out.push((name, buf));
            }
        }
        i = data_end.max(data_start + 1);
    }
    Ok(out)
}

/// Minimal pure-Rust RFC 1951 raw DEFLATE decoder (uncompressed, fixed Huffman, dynamic Huffman)
/// so OOXML (`.docx`/`.xlsx`/`.pptx`) previews work natively without touching `Cargo.lock`.
fn inflate_raw_deflate(src: &[u8]) -> Option<Vec<u8>> {
    struct Bits<'a> {
        src: &'a [u8],
        pos: usize,
        buf: u32,
        cnt: u32,
    }
    impl<'a> Bits<'a> {
        fn read(&mut self, n: u32) -> Option<u32> {
            while self.cnt < n {
                let b = *self.src.get(self.pos)?;
                self.pos += 1;
                self.buf |= u32::from(b) << self.cnt;
                self.cnt += 8;
            }
            let val = self.buf & ((1u32 << n) - 1);
            self.buf >>= n;
            self.cnt -= n;
            Some(val)
        }
        fn align_byte(&mut self) {
            let drop = self.cnt & 7;
            self.buf >>= drop;
            self.cnt -= drop;
        }
    }
    struct Huff {
        counts: [u16; 16],
        symbols: Vec<u16>,
    }
    impl Huff {
        fn build(lengths: &[u8]) -> Option<Self> {
            let mut counts = [0u16; 16];
            for &l in lengths {
                if l > 15 {
                    return None;
                }
                counts[usize::from(l)] += 1;
            }
            counts[0] = 0;
            let mut offsets = [0u16; 16];
            let mut total = 0u16;
            for b in 1..=15 {
                offsets[b] = total;
                total = total.checked_add(counts[b])?;
            }
            let mut symbols = vec![0u16; usize::from(total)];
            for (sym, &l) in lengths.iter().enumerate() {
                if l != 0 {
                    let idx = usize::from(offsets[usize::from(l)]);
                    symbols[idx] = sym as u16;
                    offsets[usize::from(l)] += 1;
                }
            }
            Some(Self { counts, symbols })
        }
        fn decode(&self, bits: &mut Bits<'_>) -> Option<u16> {
            let mut code = 0i32;
            let mut first = 0i32;
            let mut index = 0i32;
            for len in 1..=15 {
                code |= bits.read(1)? as i32;
                let count = i32::from(self.counts[len]);
                if code - count < first {
                    return self.symbols.get((index + (code - first)) as usize).copied();
                }
                index += count;
                first = (first + count) << 1;
                code <<= 1;
            }
            None
        }
    }
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EX: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EX: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];
    const CL_ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut bits = Bits {
        src,
        pos: 0,
        buf: 0,
        cnt: 0,
    };
    let mut out = Vec::with_capacity(src.len().saturating_mul(2).min(4 * 1024 * 1024));
    loop {
        let bfinal = bits.read(1)?;
        let btype = bits.read(2)?;
        if btype == 0 {
            bits.align_byte();
            let len = bits.read(16)? as usize;
            let _nlen = bits.read(16)?;
            for _ in 0..len {
                out.push(bits.read(8)? as u8);
            }
        } else if btype == 1 || btype == 2 {
            let (lit_h, dist_h) = if btype == 1 {
                let mut ll = [0u8; 288];
                for x in &mut ll[0..144] {
                    *x = 8;
                }
                for x in &mut ll[144..256] {
                    *x = 9;
                }
                for x in &mut ll[256..280] {
                    *x = 7;
                }
                for x in &mut ll[280..288] {
                    *x = 8;
                }
                (Huff::build(&ll)?, Huff::build(&[5u8; 32])?)
            } else {
                let hlit = bits.read(5)? as usize + 257;
                let hdist = bits.read(5)? as usize + 1;
                let hclen = bits.read(4)? as usize + 4;
                let mut cl = [0u8; 19];
                for i in 0..hclen {
                    cl[CL_ORDER[i]] = bits.read(3)? as u8;
                }
                let cl_h = Huff::build(&cl)?;
                let mut lengths = Vec::with_capacity(hlit + hdist);
                while lengths.len() < hlit + hdist {
                    let sym = cl_h.decode(&mut bits)?;
                    match sym {
                        0..=15 => lengths.push(sym as u8),
                        16 => {
                            let prev = *lengths.last()?;
                            let rep = bits.read(2)? as usize + 3;
                            lengths.extend(std::iter::repeat_n(prev, rep));
                        }
                        17 => {
                            let rep = bits.read(3)? as usize + 3;
                            lengths.extend(std::iter::repeat_n(0, rep));
                        }
                        18 => {
                            let rep = bits.read(7)? as usize + 11;
                            lengths.extend(std::iter::repeat_n(0, rep));
                        }
                        _ => return None,
                    }
                }
                (
                    Huff::build(&lengths[..hlit])?,
                    Huff::build(&lengths[hlit..hlit + hdist])?,
                )
            };
            loop {
                let sym = lit_h.decode(&mut bits)?;
                if sym < 256 {
                    out.push(sym as u8);
                } else if sym == 256 {
                    break;
                } else {
                    let li = usize::from(sym - 257);
                    let len = usize::from(*LEN_BASE.get(li)?)
                        + bits.read(u32::from(*LEN_EX.get(li)?))? as usize;
                    let di = usize::from(dist_h.decode(&mut bits)?);
                    let dist = usize::from(*DIST_BASE.get(di)?)
                        + bits.read(u32::from(*DIST_EX.get(di)?))? as usize;
                    if dist == 0 || dist > out.len() {
                        return None;
                    }
                    for _ in 0..len {
                        let b = out[out.len() - dist];
                        out.push(b);
                        if out.len() > 16 * 1024 * 1024 {
                            return Some(out);
                        }
                    }
                }
            }
        } else {
            return None;
        }
        if bfinal != 0 {
            break;
        }
    }
    Some(out)
}

/// Splits a Markdown document into presentation slides by `---` horizontal rules or `## ` headings.
pub fn split_markdown_slides(md: &str) -> Vec<(String, String)> {
    let mut slides: Vec<(String, String)> = Vec::new();
    let mut cur_title = String::new();
    let mut cur_body = String::new();
    let flush = |slides: &mut Vec<(String, String)>, title: &mut String, body: &mut String| {
        let t = title.trim().to_owned();
        let b = body.trim().to_owned();
        if !t.is_empty() || !b.is_empty() {
            let heading = if t.is_empty() {
                format!("Slide {}", slides.len() + 1)
            } else {
                t
            };
            slides.push((heading, b));
        }
        title.clear();
        body.clear();
    };
    let mut in_fence = false;
    for line in md.lines() {
        let t = line.trim();
        if t.starts_with("```") {
            in_fence = !in_fence;
        }
        if !in_fence && (t == "---" || t == "***") {
            flush(&mut slides, &mut cur_title, &mut cur_body);
            continue;
        }
        if !in_fence && (t.starts_with("# ") || t.starts_with("## ")) {
            if !cur_title.is_empty() || !cur_body.trim().is_empty() {
                flush(&mut slides, &mut cur_title, &mut cur_body);
            }
            cur_title = t.trim_start_matches('#').trim().to_owned();
            continue;
        }
        cur_body.push_str(line);
        cur_body.push('\n');
    }
    flush(&mut slides, &mut cur_title, &mut cur_body);
    if slides.is_empty() {
        slides.push(("Slide 1".into(), md.trim().to_owned()));
    }
    slides
}

impl Desk {
    /// Handles a real 3D WebGL2 raycast hit posted by `vendor/model3d.html`.
    pub(in crate::desk) fn hear_3d_pick(&mut self, msg: &Value) {
        let guest_id = msg["guest"].as_u64().unwrap_or(0) as u32;
        let pick = &msg["payload"]["pick"];
        let Some(node) = pick["node"].as_str() else {
            return;
        };
        let mat = pick["material"].as_str().unwrap_or("Default");
        let f3 = |v: &Value| -> [f32; 3] {
            [
                v[0].as_f64().unwrap_or(0.0) as f32,
                v[1].as_f64().unwrap_or(0.0) as f32,
                v[2].as_f64().unwrap_or(0.0) as f32,
            ]
        };
        let pos = f3(&pick["localPos"]);
        let norm = f3(&pick["normal"]);
        let doc_path = self.documents.iter().find_map(|d| match &d.content {
            super::Content::Media(m) if m.guest_id == Some(guest_id) => Some(d.path.clone()),
            _ => None,
        });
        if let Some(p) = doc_path {
            self.doc_stage
                .last_3d_pick
                .insert(p, (node.to_owned(), mat.to_owned(), pos, norm));
        }
    }

    fn apply_doc_versions_payload(&mut self, path: &str, v: &Value) {
        let mut out = Vec::new();
        for item in v["versions"].as_array().into_iter().flatten() {
            let id = item["id"].as_str().unwrap_or_default().to_owned();
            let cached = self
                .doc_stage
                .version_texts
                .get(&(path.to_owned(), id.clone()))
                .cloned()
                .unwrap_or_default();
            out.push(DocVersion {
                id,
                label: item["label"].as_str().unwrap_or("v?").to_owned(),
                at: item["at"].as_u64().unwrap_or(0),
                content: cached,
                is_binary: item["is_binary"] == true,
                finalized: item["finalized"] == true,
                final_note: item["final_note"].as_str().unwrap_or_default().to_owned(),
            });
        }
        self.doc_stage.versions.insert(path.to_owned(), out);
        if let Some(sf) = v.get("staleFinal").filter(|x| x.is_object()) {
            let lbl = sf["label"].as_str().unwrap_or_default().to_owned();
            let n = sf["edits"].as_u64().unwrap_or(0) as usize;
            if !lbl.is_empty() && n > 0 {
                self.doc_stage
                    .stale_finals
                    .insert(path.to_owned(), (lbl, n));
            } else {
                self.doc_stage.stale_finals.remove(path);
            }
        } else {
            self.doc_stage.stale_finals.remove(path);
        }
    }

    pub(in crate::desk) fn load_doc_versions(&mut self, path: &str) {
        let p = path.to_owned();
        self.client.ask(
            "docVersions:list",
            vec![serde_json::json!({ "filePath": path })],
            move |desk, res| {
                if let Ok(v) = res {
                    desk.apply_doc_versions_payload(&p, &v);
                }
            },
        );
    }

    pub(in crate::desk) fn auto_snapshot_doc_version(&mut self, path: &str) {
        // Only auto-snapshot document/table files that expose Version History (avoid bloating snapshots for Git code files).
        let is_doc = is_markdown(path)
            || super::is_csv(path)
            || super::is_multitable(path)
            || path.to_ascii_lowercase().ends_with(".txt");
        if !is_doc {
            return;
        }
        let Some(content) = self.document(path).and_then(Document::text) else {
            return;
        };
        let p = path.to_owned();
        self.client.ask(
            "docVersions:snapshot",
            vec![serde_json::json!({ "filePath": path, "content": content, "isBinary": false })],
            move |desk, res| {
                if let Ok(v) = res {
                    desk.apply_doc_versions_payload(&p, &v);
                }
            },
        );
    }

    pub(in crate::desk) fn save_doc_version_snapshot(&mut self, path: &str) {
        let is_img = self
            .document(path)
            .is_some_and(|d| matches!(d.content, super::Content::Picture(_)));
        let text = self.document(path).and_then(Document::text);
        if !is_img && text.is_none() {
            return;
        }
        let mut req = serde_json::json!({
            "filePath": path,
            "isBinary": is_img,
        });
        if let Some(ref t) = text {
            req["content"] = serde_json::json!(t);
        }
        let p = path.to_owned();
        self.client.ask(
            "docVersions:snapshot",
            vec![req],
            move |desk, res| match res {
                Ok(v) => {
                    let lbl = v["saved"]["label"].as_str().unwrap_or("v?").to_owned();
                    let vid = v["saved"]["id"].as_str().unwrap_or_default().to_owned();
                    if let Some(t) = text {
                        desk.doc_stage.version_texts.insert((p.clone(), vid), t);
                    }
                    desk.apply_doc_versions_payload(&p, &v);
                    let msg = if desk.chinese {
                        format!("已落盘保存版本快照 {lbl}")
                    } else {
                        format!("Saved disk snapshot {lbl}")
                    };
                    desk.tell(msg, None);
                }
                Err(e) => desk.complain(e),
            },
        );
    }

    pub(in crate::desk) fn toggle_doc_version_final(&mut self, path: &str, vid: &str) {
        let currently_final = self
            .doc_stage
            .versions
            .get(path)
            .and_then(|l| l.iter().find(|v| v.id == vid))
            .is_some_and(|v| v.finalized);
        if currently_final {
            let p = path.to_owned();
            self.client.ask(
                "docVersions:markFinal",
                vec![serde_json::json!({ "filePath": path, "versionId": vid, "finalized": false })],
                move |desk, res| {
                    if let Ok(v) = res {
                        desk.apply_doc_versions_payload(&p, &v);
                    }
                },
            );
            return;
        }
        let (p, v_id) = (path.to_owned(), vid.to_owned());
        let title = self.say(
            "标为定稿 ★（可选用途备注）",
            "Mark as Final ★ (Optional Note)",
        );
        let ok = self.say("标为定稿", "Mark Final");
        let mut dlg = Dialog::new(title, ok, move |desk, note| {
            desk.dialog = None;
            let p_cb = p.clone();
            desk.client.ask(
                "docVersions:markFinal",
                vec![serde_json::json!({
                    "filePath": p,
                    "versionId": v_id,
                    "finalized": true,
                    "note": note.trim(),
                })],
                move |desk, res| {
                    if let Ok(v) = res {
                        desk.apply_doc_versions_payload(&p_cb, &v);
                    }
                },
            );
        });
        dlg.field = Some((
            String::new(),
            self.say(
                "例如：发给客户评审的正式稿 / 发布版",
                "e.g. Sent to client / Release",
            )
            .to_owned(),
        ));
        self.dialog = Some(dlg);
    }

    pub(in crate::desk) fn fetch_version_for_compare(
        &mut self,
        path: &str,
        vid: &str,
        is_binary: bool,
        label: &str,
    ) {
        let key = (path.to_owned(), vid.to_owned());
        if !is_binary && self.doc_stage.version_texts.contains_key(&key) {
            self.doc_stage.compare_vid = Some(vid.to_owned());
            return;
        }
        let (p, v_id, lbl) = (path.to_owned(), vid.to_owned(), label.to_owned());
        self.client.ask(
            "docVersions:read",
            vec![serde_json::json!({ "filePath": path, "versionId": vid })],
            move |desk, res| match res {
                Ok(v) => {
                    if v["isBinary"] == true {
                        if let Some(pp) = v["payloadPath"].as_str() {
                            desk.doc_stage
                                .image_compare
                                .insert(p.clone(), (pp.to_owned(), lbl, 0.5));
                        }
                    } else if let Some(content) = v["content"].as_str() {
                        desk.doc_stage
                            .version_texts
                            .insert((p.clone(), v_id.clone()), content.to_owned());
                        if let Some(list) = desk.doc_stage.versions.get_mut(&p) {
                            if let Some(item) = list.iter_mut().find(|x| x.id == v_id) {
                                item.content = content.to_owned();
                            }
                        }
                        desk.doc_stage.compare_vid = Some(v_id);
                    }
                }
                Err(e) => desk.complain(e),
            },
        );
    }

    pub(in crate::desk) fn restore_doc_version(&mut self, path: &str, vid: &str) {
        let p = path.to_owned();
        let v_id = vid.to_owned();
        self.client.ask(
            "docVersions:read",
            vec![serde_json::json!({ "filePath": path, "versionId": vid })],
            move |desk, res| match res {
                Ok(v) => {
                    if v["isBinary"] == true {
                        if let Some(pp) = v["payloadPath"].as_str() {
                            if let Ok(bytes) = std::fs::read(pp) {
                                let _ = std::fs::write(&p, bytes);
                                desk.read_document(&p);
                            }
                        }
                    } else if let Some(content) = v["content"].as_str() {
                        desk.doc_stage
                            .version_texts
                            .insert((p.clone(), v_id), content.to_owned());
                        if let Some(doc) = desk.document(&p) {
                            if let Some(ed) = doc.editor().cloned() {
                                let len = ed.text().encode_utf16().count();
                                ed.replace_range(0..len, content);
                            } else {
                                desk.rewrite_markdown_document(&p, content.to_owned());
                            }
                        }
                    }
                    let msg = desk
                        .say(
                            "已将文件恢复到该历史版本",
                            "Restored file to selected version",
                        )
                        .to_owned();
                    desk.tell(msg, None);
                }
                Err(e) => desk.complain(e),
            },
        );
    }

    pub(in crate::desk) fn handoff_version_to_chat(&mut self, path: &str, label: &str) {
        let prompt = if self.chinese {
            format!("请基于文件 `{path}` 的历史版本 {label} 继续修改和完善：")
        } else {
            format!("Please continue refining `{path}` based on version {label}:")
        };
        if let Some(cid) = self.current_chat() {
            self.insert_in_chat(&cid, &prompt);
            self.tree.focus("composer");
        } else {
            gugugaga_kit::clipboard::write(&prompt);
            let msg = self
                .say(
                    "已复制版本交接提示词，请粘贴到目标会话",
                    "Copied version handoff prompt",
                )
                .to_owned();
            self.tell(msg, None);
        }
    }

    pub(in crate::desk) fn has_doc_stage_strip(&self, doc: &Document) -> bool {
        is_markdown(&doc.path)
            || super::is_csv(&doc.path)
            || super::is_multitable(&doc.path)
            || matches!(
                doc.content,
                super::Content::Picture(_) | super::Content::Pdf(_) | super::Content::Media(_)
            )
            || is_office(&doc.path)
            || is_3d_model(&doc.path)
    }

    /// Rich Document Stage control strip (Width / Serif / Focus / Word Count / Slides / MultiTable / Versions / Review Loop).
    pub(super) fn doc_stage_strip(&self, doc: &Document) -> Option<Element> {
        let is_md = is_markdown(&doc.path);
        let is_csv = super::is_csv(&doc.path);
        let is_mt = super::is_multitable(&doc.path);
        let is_img = matches!(doc.content, super::Content::Picture(_));
        if !self.has_doc_stage_strip(doc) {
            return None;
        }
        let theme = &self.theme;
        let p = doc.path.clone();
        let mut items: Vec<Element> = Vec::new();
        if is_md {
            let styled = self.doc_stage.width != DocWidth::Standard
                || self.doc_stage.serif
                || self.doc_stage.focus_mode;
            items.push(
                row([
                    icon(
                        "textformat.size",
                        11.5,
                        if styled {
                            theme.primary
                        } else {
                            theme.muted_foreground
                        },
                    ),
                    words(
                        self.say("排版", "Typography"),
                        11.5,
                        if styled {
                            theme.primary
                        } else {
                            theme.foreground
                        },
                    )
                    .medium(),
                    icon("chevron.down", 8.5, theme.muted_foreground),
                ])
                .name("doc typography menu")
                .hint(self.say(
                    "页面宽度、衬线排版与专注模式",
                    "Page width, serif typography & focus mode",
                ))
                .gap(4.0)
                .height(22.0)
                .pad_x(7.0)
                .radius(5.0)
                .background_if(styled, theme.primary.alpha(0.14))
                .hover(theme.accent)
                .opens(menu(|desk| {
                    let w = desk.doc_stage.width;
                    let serif = desk.doc_stage.serif;
                    let focus = desk.doc_stage.focus_mode;
                    vec![
                        gugugaga_kit::menu::Item::Heading(
                            desk.say("页面宽度", "Reading Width").into(),
                        ),
                        item(desk.say("标准宽度", "Standard Width"), |d| {
                            d.doc_stage.width = DocWidth::Standard;
                        })
                        .checked(w == DocWidth::Standard)
                        .into(),
                        item(desk.say("宽屏", "Wide"), |d| {
                            d.doc_stage.width = DocWidth::Wide;
                        })
                        .checked(w == DocWidth::Wide)
                        .into(),
                        item(desk.say("全宽", "Full Width"), |d| {
                            d.doc_stage.width = DocWidth::Full;
                        })
                        .checked(w == DocWidth::Full)
                        .into(),
                        gugugaga_kit::menu::Item::Line,
                        item(desk.say("衬线排版 (Serif)", "Editorial Serif"), |d| {
                            d.doc_stage.serif = !d.doc_stage.serif;
                        })
                        .checked(serif)
                        .into(),
                        item(desk.say("专注模式 (Focus)", "Focus Mode"), |d| {
                            d.doc_stage.focus_mode = !d.doc_stage.focus_mode;
                        })
                        .checked(focus)
                        .into(),
                    ]
                })),
            );
            let txt = doc.text().unwrap_or_default();
            let (wc, mins) = super::block_doc::word_count_and_minutes(&txt);
            if wc > 0 {
                let stats_lbl = if self.chinese {
                    format!("{wc} 字 · 约 {mins} 分钟")
                } else {
                    format!("{wc} words · ~{mins} min")
                };
                items.push(
                    words(stats_lbl, 10.5, theme.muted_foreground)
                        .mono()
                        .pad_x(4.0),
                );
            }
            let p_slides = p.clone();
            let in_slides = self
                .doc_stage
                .slides
                .as_ref()
                .is_some_and(|(sp, _)| sp == &p);
            items.push(
                button(
                    theme,
                    if in_slides {
                        self.say("退出演示", "Exit Slides")
                    } else {
                        self.say("幻灯片演示", "Slides")
                    },
                    if in_slides {
                        Kind::Primary
                    } else {
                        Kind::Secondary
                    },
                    on(move |desk| {
                        if desk
                            .doc_stage
                            .slides
                            .as_ref()
                            .is_some_and(|(sp, _)| sp == &p_slides)
                        {
                            desk.doc_stage.slides = None;
                        } else {
                            desk.doc_stage.slides = Some((p_slides.clone(), 0));
                        }
                    }),
                )
                .name("doc slides toggle")
                .height(22.0),
            );
        }
        if is_csv {
            let p_conv = p.clone();
            items.push(
                button(
                    theme,
                    self.say("转为多维表格 (.mtable.json)", "Convert to Multi-Table"),
                    Kind::Primary,
                    on(move |desk| desk.convert_csv_to_multitable(&p_conv)),
                )
                .name("csv to multitable")
                .height(22.0),
            );
        }
        if let Some((flbl, edits)) = self.doc_stage.stale_finals.get(&p) {
            let warn_txt = if self.chinese {
                format!("定稿是 {flbl}，之后又改了 {edits} 次")
            } else {
                format!("Final was {flbl} · {edits} edits since")
            };
            items.push(
                row([
                    icon("exclamationmark.triangle.fill", 10.5, theme.warning),
                    words(warn_txt, 10.5, theme.warning).medium(),
                ])
                .gap(4.0)
                .height(20.0)
                .pad_x(7.0)
                .radius(5.0)
                .background(theme.warning.alpha(0.14)),
            );
        }
        items.push(space());
        // Version Snapshot & History drawer toggle (only for snapshot-capable text/image documents).
        if is_md || is_csv || is_mt || is_img {
            let ver_count = self.doc_stage.versions.get(&p).map_or(0, Vec::len);
            let p_snap = p.clone();
            let p_hist = p.clone();
            let hist_open = self.doc_stage.history_open.as_deref() == Some(p.as_str());
            items.push(
                button(
                    theme,
                    self.say("存版本快照", "Snapshot"),
                    Kind::Quiet,
                    on(move |desk| desk.save_doc_version_snapshot(&p_snap)),
                )
                .height(22.0),
            );
            let hist_lbl = if ver_count > 0 {
                format!("{} ({ver_count})", self.say("版本历史", "Versions"))
            } else {
                self.say("版本历史", "Versions").to_owned()
            };
            items.push(
                button(
                    theme,
                    &hist_lbl,
                    if hist_open {
                        Kind::Primary
                    } else {
                        Kind::Quiet
                    },
                    on(move |desk| {
                        if desk.doc_stage.history_open.as_deref() == Some(p_hist.as_str()) {
                            desk.doc_stage.history_open = None;
                        } else {
                            desk.doc_stage.history_open = Some(p_hist.clone());
                            desk.load_doc_versions(&p_hist);
                        }
                    }),
                )
                .name("doc versions toggle")
                .height(22.0),
            );
        }
        // Universal 8-Media Review Drawer toggle
        items.push(self.review_drawer_button(&p));
        Some(
            row(items)
                .name("doc stage strip")
                .gap(5.0)
                .height(28.0)
                .pad_x(10.0)
                .background(theme.card),
        )
    }

    /// Presentation Slides Mode renderer for Markdown documents.
    pub(super) fn doc_slides_view(&self, doc: &Document) -> Option<Element> {
        let (sp, idx) = self.doc_stage.slides.as_ref()?;
        if sp != &doc.path {
            return None;
        }
        let text = doc.text().unwrap_or_default();
        let slides = split_markdown_slides(&text);
        let cur = (*idx).min(slides.len().saturating_sub(1));
        let (title, body) = &slides[cur];
        let theme = &self.theme;
        let p_prev = doc.path.clone();
        let p_next = doc.path.clone();
        let prev_i = cur.saturating_sub(1);
        let next_i = (cur + 1).min(slides.len().saturating_sub(1));

        let slide_card = column([
            words(title, 26.0, theme.primary).semibold(),
            line(theme.border),
            scroll([words(body, 16.0, theme.foreground).lines(30)]).grow(),
            row([
                words(
                    format!("{} / {}", cur + 1, slides.len()),
                    12.0,
                    theme.muted_foreground,
                )
                .mono()
                .grow(),
                button(
                    theme,
                    self.say("上一页", "Previous"),
                    Kind::Secondary,
                    on(move |desk| desk.doc_stage.slides = Some((p_prev.clone(), prev_i))),
                )
                .height(26.0),
                button(
                    theme,
                    self.say("下一页", "Next"),
                    Kind::Primary,
                    on(move |desk| desk.doc_stage.slides = Some((p_next.clone(), next_i))),
                )
                .height(26.0),
            ])
            .gap(8.0),
        ])
        .name("presentation slide")
        .gap(16.0)
        .padding(32.0)
        .width(860.0)
        .height(540.0)
        .radius(16.0)
        .border(theme.border)
        .background(theme.card)
        .shadow();

        Some(
            column([slide_card])
                .align(Align::Center)
                .justify(Align::Center)
                .background(theme.background),
        )
    }

    /// Document Multi-Version History & Side-by-Side Compare Drawer.
    pub(super) fn doc_version_drawer(&self, doc: &Document) -> Option<Element> {
        if self.doc_stage.history_open.as_deref() != Some(doc.path.as_str()) {
            return None;
        }
        let theme = &self.theme;
        let versions = self
            .doc_stage
            .versions
            .get(&doc.path)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let cur_now = now();
        let mut rows_ui: Vec<Element> = Vec::new();
        for v in versions.iter().rev() {
            let (p1, id1) = (doc.path.clone(), v.id.clone());
            let (p2, id2) = (doc.path.clone(), v.id.clone());
            let (p_cmp, id_cmp, lbl_cmp) = (doc.path.clone(), v.id.clone(), v.label.clone());
            let (p_ho, lbl_ho) = (doc.path.clone(), v.label.clone());
            let is_bin = v.is_binary;
            let comparing = self.doc_stage.compare_vid.as_deref() == Some(v.id.as_str());
            let is_base = self.doc_stage.compare_base_vid.as_deref() == Some(v.id.as_str());
            let mut r = vec![
                words(&v.label, 12.0, theme.primary).mono().semibold(),
                words(
                    moment(self.chinese, v.at, cur_now),
                    11.0,
                    theme.muted_foreground,
                ),
            ];
            if !v.final_note.is_empty() {
                r.push(words(&v.final_note, 10.5, theme.muted_foreground).shrink());
            }
            r.push(space());
            if v.finalized {
                r.push(
                    row([words(self.say("定稿 ★", "Final ★"), 10.5, theme.warning).semibold()])
                        .height(18.0)
                        .pad_x(6.0)
                        .radius(4.0)
                        .background(theme.warning.alpha(0.16)),
                );
            }
            if !is_bin {
                let id_b = v.id.clone();
                let p_b = doc.path.clone();
                let lbl_b = v.label.clone();
                r.push(
                    button(
                        theme,
                        if is_base {
                            self.say("基准版 ✓", "Base ✓")
                        } else {
                            self.say("设为基准", "Set Base")
                        },
                        if is_base { Kind::Primary } else { Kind::Quiet },
                        on(move |desk| {
                            if desk.doc_stage.compare_base_vid.as_deref() == Some(id_b.as_str()) {
                                desk.doc_stage.compare_base_vid = None;
                            } else {
                                desk.doc_stage.compare_base_vid = Some(id_b.clone());
                                desk.fetch_version_for_compare(&p_b, &id_b, false, &lbl_b);
                            }
                        }),
                    )
                    .height(20.0),
                );
            }
            r.push(
                button(
                    theme,
                    if is_bin {
                        self.say("对比滑块", "Split Slider")
                    } else if comparing {
                        self.say("收起对比", "Hide Diff")
                    } else {
                        self.say("对比", "Compare")
                    },
                    if comparing {
                        Kind::Primary
                    } else {
                        Kind::Quiet
                    },
                    on(move |desk| {
                        if !is_bin && desk.doc_stage.compare_vid.as_deref() == Some(id_cmp.as_str())
                        {
                            desk.doc_stage.compare_vid = None;
                        } else {
                            desk.fetch_version_for_compare(&p_cmp, &id_cmp, is_bin, &lbl_cmp);
                        }
                    }),
                )
                .height(20.0),
            );
            r.push(
                button(
                    theme,
                    self.say("交给会话继续改", "Continue in Chat"),
                    Kind::Quiet,
                    on(move |desk| desk.handoff_version_to_chat(&p_ho, &lbl_ho)),
                )
                .height(20.0),
            );
            r.push(
                button(
                    theme,
                    if v.finalized {
                        self.say("取消定稿", "Unmark")
                    } else {
                        self.say("标为定稿", "Mark Final")
                    },
                    Kind::Quiet,
                    on(move |desk| desk.toggle_doc_version_final(&p1, &id1)),
                )
                .height(20.0),
            );
            r.push(
                button(
                    theme,
                    self.say("恢复", "Restore"),
                    Kind::Secondary,
                    on(move |desk| desk.restore_doc_version(&p2, &id2)),
                )
                .height(20.0),
            );
            rows_ui.push(row(r).gap(5.0).pad(4.0, 8.0, 4.0, 8.0));
            if comparing && !is_bin {
                let left_text = self
                    .doc_stage
                    .version_texts
                    .get(&(doc.path.clone(), v.id.clone()))
                    .map(String::as_str)
                    .unwrap_or(v.content.as_str());
                let right_text = self
                    .doc_stage
                    .compare_base_vid
                    .as_ref()
                    .filter(|b| b.as_str() != v.id.as_str())
                    .and_then(|b| {
                        self.doc_stage
                            .version_texts
                            .get(&(doc.path.clone(), b.clone()))
                    })
                    .cloned()
                    .unwrap_or_else(|| doc.text().unwrap_or_default());
                let diff = similar::TextDiff::from_lines(left_text, &right_text);
                let mut diff_lines: Vec<Element> = Vec::new();
                for change in diff.iter_all_changes().take(80) {
                    let (prefix, col) = match change.tag() {
                        similar::ChangeTag::Delete => ("- ", theme.git_deleted),
                        similar::ChangeTag::Insert => ("+ ", theme.git_added),
                        similar::ChangeTag::Equal => continue,
                    };
                    diff_lines.push(
                        words(
                            format!("{prefix}{}", change.value().trim_end_matches('\n')),
                            11.0,
                            col,
                        )
                        .mono(),
                    );
                }
                if diff_lines.is_empty() {
                    diff_lines.push(words(
                        self.say("两个版本内容完全一致", "Versions are identical"),
                        11.0,
                        theme.muted_foreground,
                    ));
                }
                rows_ui.push(
                    scroll([column(diff_lines).gap(2.0).padding(6.0)])
                        .up_to(140.0)
                        .radius(6.0)
                        .border(theme.border)
                        .background(theme.card),
                );
            }
        }
        if rows_ui.is_empty() {
            rows_ui.push(
                words(
                    self.say(
                        "尚未保存版本快照，点击上方「存版本快照」记录 v1…vN",
                        "No snapshots yet — click Snapshot above to save v1…vN",
                    ),
                    11.5,
                    theme.muted_foreground,
                )
                .pad(6.0, 8.0, 6.0, 8.0),
            );
        }
        Some(
            column([
                column(rows_ui).gap(2.0).pad(4.0, 6.0, 6.0, 6.0),
                line(theme.border),
            ])
            .name("doc version history")
            .background(theme.sidebar),
        )
    }

    /// Native Office (`.docx`/`.xlsx`/`.pptx`) & 3D (`.gltf`/`.glb`) Stage Viewer.
    pub(super) fn special_document_view(&self, doc: &Document) -> Option<Element> {
        let theme = &self.theme;
        if is_office(&doc.path) {
            let body = match extract_office_preview(&doc.path) {
                Ok((kind, lines)) => {
                    let mut rows_ui = vec![
                        row([
                            icon("doc.richtext", 15.0, theme.primary),
                            words(kind, 14.0, theme.foreground).semibold().grow(),
                        ])
                        .gap(8.0),
                        line(theme.border),
                    ];
                    for l in lines.into_iter().take(400) {
                        rows_ui.push(words(l, 13.0, theme.foreground).lines(6));
                    }
                    scroll([column(rows_ui).gap(8.0).padding(20.0)])
                }
                Err(err) => column([words(err, 13.0, theme.destructive)]).padding(20.0),
            };
            return Some(body.name("office viewer"));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_markdown_into_presentation_slides() {
        let md = "# Intro\nHello\n\n---\n\n## Architecture\nDetails\n\n## Next Steps\nDone";
        let slides = split_markdown_slides(md);
        assert_eq!(slides.len(), 3);
        assert_eq!(slides[0].0, "Intro");
        assert_eq!(slides[1].0, "Architecture");
        assert_eq!(slides[2].0, "Next Steps");
    }

    #[test]
    fn supports_all_13_multitable_column_types() {
        assert_eq!(crate::backend::multitable::FieldType::ALL.len(), 13);
    }
}
