//! Lossless PDF export with an optional invisible searchable OCR text layer.
use crate::img::{Image, Rect};
use crate::ocr::{Line, Page};
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;

/// 96 DPI screen pixels -> PDF points (72 pt/in).
const PT_PER_PX: f32 = 0.75;
/// PDF 1.4 viewers cap page dimensions at 14,400 pt (19,200 px at 96 DPI).
const MAX_SINGLE_PAGE_PX: i32 = 19_200;
/// Slice height when an ultra-tall scrolling capture exceeds a single PDF page.
const SLICE_PAGE_PX: i32 = 16_000;

/// Save `img` as a PDF. When `ocr` is `Some`, embed an invisible selectable/searchable Unicode text layer.
pub fn save(img: &Image, path: &Path, ocr: Option<&Page>) -> Result<()> {
    if img.w <= 0 || img.h <= 0 {
        bail!("Cannot save an empty image as PDF");
    }
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("Cannot create {}", d.display()))?;
    }
    let bytes = build(img, ocr)?;
    let tmp = path.with_extension("pdf.part");
    if let Err(e) = std::fs::write(&tmp, &bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("Cannot save {}", path.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("Cannot save {}", path.display()));
    }
    Ok(())
}

/// Build the complete PDF bytes in memory.
pub fn build(img: &Image, ocr: Option<&Page>) -> Result<Vec<u8>> {
    let flat = img.sdr().over_white();
    let slices = page_slices(flat.h);

    // Collect every unique Unicode character used in the OCR text so we can assign compact 16-bit CIDs.
    let mut cids = CidTable::default();
    if let Some(p) = ocr {
        for l in &p.lines {
            for w in &l.words {
                for ch in w.text.chars() {
                    cids.intern(ch);
                }
            }
            if l.words.len() > 1 {
                cids.intern(' ');
            }
        }
        if p.lines.is_empty()
            && let Some(plain) = &p.plain
        {
            for ch in plain.chars() {
                if !ch.is_control() {
                    cids.intern(ch);
                }
            }
        }
    }

    let mut w = Writer::new();
    let catalog_id = w.reserve();
    let pages_id = w.reserve();

    let font_id = if !cids.order.is_empty() { Some(write_ocr_font(&mut w, &cids)) } else { None };

    let mut page_ids = Vec::with_capacity(slices.len());
    for (idx, &(y0, h)) in slices.iter().enumerate() {
        let slice = if slices.len() == 1 { flat.clone() } else { flat.crop(Rect::new(0, y0, flat.w, h)) };
        let im_id = write_image_xobject(&mut w, &slice)?;

        let w_pt = slice.w as f32 * PT_PER_PX;
        let h_pt = slice.h as f32 * PT_PER_PX;
        let mut content = format!("q\n{w_pt:.2} 0 0 {h_pt:.2} 0 0 cm\n/Im0 Do\nQ\n");

        if let (Some(_), Some(p)) = (font_id, ocr) {
            append_ocr_stream(&mut content, p, y0, h, w_pt, h_pt, idx == 0, &cids);
        }

        let content_id = w.add_stream("", content.as_bytes());
        let font_res = match font_id {
            Some(fid) => format!(" /Font << /F0 {fid} 0 R >>"),
            None => String::new(),
        };
        let page_dict = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 {w_pt:.2} {h_pt:.2}] /Resources << /XObject << /Im0 {im_id} 0 R >>{font_res} >> /Contents {content_id} 0 R >>"
        );
        page_ids.push(w.add_obj(page_dict.as_bytes()));
    }

    let kids: String = page_ids.iter().map(|id| format!("{id} 0 R")).collect::<Vec<_>>().join(" ");
    w.set_obj(pages_id, format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", page_ids.len()).as_bytes());
    w.set_obj(catalog_id, format!("<< /Type /Catalog /Pages {pages_id} 0 R >>").as_bytes());
    Ok(w.finish(catalog_id))
}

fn page_slices(total_h: i32) -> Vec<(i32, i32)> {
    if total_h <= MAX_SINGLE_PAGE_PX {
        return vec![(0, total_h)];
    }
    let mut out = Vec::new();
    let mut y = 0;
    while y < total_h {
        let h = (total_h - y).min(SLICE_PAGE_PX);
        out.push((y, h));
        y += h;
    }
    out
}

/// Extract concatenated PNG IDAT bytes when PNG is 8-bit non-interlaced RGB or Gray.
struct PngRaw {
    colors: u8,
    idat: Vec<u8>,
}
fn parse_png_idat(png: &[u8]) -> Option<PngRaw> {
    if png.len() < 33 || &png[0..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut pos = 8;
    let mut colors = None;
    let mut idat = Vec::new();
    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().ok()?) as usize;
        let kind = &png[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.checked_add(len)?;
        if data_end + 4 > png.len() {
            return None;
        }
        let data = &png[data_start..data_end];
        if kind == b"IHDR" {
            if data.len() < 13 {
                return None;
            }
            let bit_depth = data[8];
            let color_type = data[9];
            let compression = data[10];
            let filter = data[11];
            let interlace = data[12];
            if bit_depth != 8 || compression != 0 || filter != 0 || interlace != 0 {
                return None;
            }
            colors = match color_type {
                2 => Some(3),
                0 => Some(1),
                _ => return None,
            };
        } else if kind == b"IDAT" {
            idat.extend_from_slice(data);
        } else if kind == b"IEND" {
            break;
        }
        pos = data_end + 4;
    }
    let colors = colors?;
    if idat.is_empty() {
        return None;
    }
    Some(PngRaw { colors, idat })
}

fn write_image_xobject(w: &mut Writer, img: &Image) -> Result<usize> {
    if let Ok(png) = img.png()
        && let Some(raw) = parse_png_idat(&png)
    {
        let cs = if raw.colors == 1 { "/DeviceGray" } else { "/DeviceRGB" };
        let dict = format!(
            "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace {cs} /BitsPerComponent 8 /Filter /FlateDecode /DecodeParms << /Predictor 15 /Colors {} /BitsPerComponent 8 /Columns {} >>",
            img.w, img.h, raw.colors, img.w
        );
        return Ok(w.add_stream(&dict, &raw.idat));
    }
    let jpg = img.jpeg()?;
    let dict = format!(
        "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode",
        img.w, img.h
    );
    Ok(w.add_stream(&dict, &jpg))
}

#[derive(Default)]
struct CidTable {
    map: HashMap<char, u16>,
    order: Vec<char>,
}
impl CidTable {
    fn intern(&mut self, ch: char) -> u16 {
        if let Some(&id) = self.map.get(&ch) {
            return id;
        }
        if self.order.len() >= 0xFFFE {
            return *self.map.get(&' ').unwrap_or(&1);
        }
        let id = (self.order.len() + 1) as u16;
        self.map.insert(ch, id);
        self.order.push(ch);
        id
    }
    fn get(&self, ch: char) -> Option<u16> {
        self.map.get(&ch).copied()
    }
}

fn encode_hex_cids(s: &str, cids: &CidTable) -> String {
    let mut out = String::with_capacity(s.len() * 4 + 2);
    out.push('<');
    for ch in s.chars() {
        if let Some(id) = cids.get(ch) {
            let _ = write!(out, "{id:04X}");
        }
    }
    out.push('>');
    out
}

fn append_ocr_stream(out: &mut String, page: &Page, y0: i32, slice_h: i32, w_pt: f32, h_pt: f32, first_page: bool, cids: &CidTable) {
    let y0_f = y0 as f32;
    let y1_f = (y0 + slice_h) as f32;
    let space_hex = cids.get(' ').map(|id| format!("<{id:04X}>"));
    let mut started = false;

    for line in &page.lines {
        if line.words.is_empty() {
            continue;
        }
        let mut cy_sum = 0.0;
        for word in &line.words {
            cy_sum += word.r.y + word.r.h * 0.5;
        }
        let cy = cy_sum / line.words.len() as f32;
        if cy < y0_f || cy >= y1_f {
            continue;
        }
        if !started {
            out.push_str("BT\n/F0 1 Tf\n3 Tr\n");
            started = true;
        }
        append_ocr_line(out, line, y0_f, h_pt, cids, space_hex.as_deref());
    }

    if !started && first_page && page.lines.is_empty()
        && let Some(plain) = &page.plain
    {
        let lines: Vec<&str> = plain.lines().filter(|l| !l.trim().is_empty()).collect();
        if !lines.is_empty() {
            out.push_str("BT\n/F0 1 Tf\n3 Tr\n");
            let fs = 10.0f32;
            let step = (h_pt / (lines.len() as f32 + 1.0)).clamp(6.0, 14.0);
            for (i, line) in lines.iter().enumerate() {
                let hex = encode_hex_cids(line, cids);
                if hex.len() <= 2 {
                    continue;
                }
                let chars = line.chars().filter(|c| cids.get(*c).is_some()).count().max(1) as f32;
                let max_w = (w_pt - 8.0).max(10.0);
                let tz = ((max_w / (chars * 0.5 * fs)) * 100.0).min(100.0).max(5.0);
                let y = (h_pt - (i as f32 + 1.0) * step).max(2.0);
                let _ = writeln!(out, "{tz:.2} Tz {fs:.2} 0 0 {fs:.2} 4.00 {y:.2} Tm {hex} Tj");
            }
            out.push_str("ET\n");
        }
        return;
    }

    if started {
        out.push_str("ET\n");
    }
}

fn append_ocr_line(out: &mut String, line: &Line, y0_f: f32, h_pt: f32, cids: &CidTable, space_hex: Option<&str>) {
    let last = line.words.len().saturating_sub(1);
    for (idx, word) in line.words.iter().enumerate() {
        let hex = encode_hex_cids(&word.text, cids);
        if hex.len() <= 2 {
            continue;
        }
        let n_chars = word.text.chars().filter(|c| cids.get(*c).is_some()).count().max(1) as f32;
        let x_pt = (word.r.x * PT_PER_PX).max(0.0);
        let box_h = (word.r.h * PT_PER_PX).max(4.0);
        let box_w = (word.r.w * PT_PER_PX).max(2.0);
        // Place baseline slightly above bottom of the word box so selection highlight matches visual glyphs.
        let y_base = (h_pt - (word.r.y - y0_f + word.r.h) * PT_PER_PX + box_h * 0.15).clamp(0.0, h_pt);
        let tz = (box_w / (n_chars * 0.5 * box_h) * 100.0).clamp(1.0, 2000.0);
        if idx < last
            && let Some(sp) = space_hex
        {
            let _ = writeln!(out, "{tz:.2} Tz {box_h:.2} 0 0 {box_h:.2} {x_pt:.2} {y_base:.2} Tm {hex} Tj {sp} Tj");
        } else {
            let _ = writeln!(out, "{tz:.2} Tz {box_h:.2} 0 0 {box_h:.2} {x_pt:.2} {y_base:.2} Tm {hex} Tj");
        }
    }
}

fn write_ocr_font(w: &mut Writer, cids: &CidTable) -> usize {
    let ttf = glyphless_ttf();
    let ff_id = w.add_stream(&format!("/Length1 {}", ttf.len()), &ttf);
    let desc_id = w.add_obj(
        format!(
            "<< /Type /FontDescriptor /FontName /HyprCaptureOCR /Flags 4 /FontBBox [0 -200 500 800] /ItalicAngle 0 /Ascent 800 /Descent -200 /CapHeight 800 /StemV 0 /FontFile2 {ff_id} 0 R >>"
        )
        .as_bytes(),
    );

    // CID 0 -> GID 0 (.notdef), CID 1..=N -> GID 1 (blank glyph).
    let mut gid_map = Vec::with_capacity((cids.order.len() + 1) * 2);
    gid_map.extend_from_slice(&0u16.to_be_bytes());
    for _ in 0..cids.order.len() {
        gid_map.extend_from_slice(&1u16.to_be_bytes());
    }
    let gid_map_id = w.add_stream("", &gid_map);

    let cid_font_id = w.add_obj(
        format!(
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /HyprCaptureOCR /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {desc_id} 0 R /DW 500 /CIDToGIDMap {gid_map_id} 0 R >>"
        )
        .as_bytes(),
    );

    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n\
         12 dict begin\n\
         begincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n\
         /CMapType 2 def\n\
         1 begincodespacerange\n\
         <0000> <FFFF>\n\
         endcodespacerange\n",
    );
    for (chunk_idx, chunk) in cids.order.chunks(100).enumerate() {
        let _ = writeln!(cmap, "{} beginbfchar", chunk.len());
        let base = chunk_idx * 100 + 1;
        for (i, &ch) in chunk.iter().enumerate() {
            let cid = (base + i) as u16;
            let mut u16buf = [0u16; 2];
            let units = ch.encode_utf16(&mut u16buf);
            let _ = write!(cmap, "<{cid:04X}> <");
            for &u in units.iter() {
                let _ = write!(cmap, "{u:04X}");
            }
            cmap.push_str(">\n");
        }
        cmap.push_str("endbfchar\n");
    }
    cmap.push_str(
        "endcmap\n\
         CMapName currentdict /CMap defineresource pop\n\
         end\n\
         end\n",
    );
    let touni_id = w.add_stream("", cmap.as_bytes());

    w.add_obj(
        format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /HyprCaptureOCR /Encoding /Identity-H /DescendantFonts [{cid_font_id} 0 R] /ToUnicode {touni_id} 0 R >>"
        )
        .as_bytes(),
    )
}

/// Build a minimal valid 2-glyph glyphless TrueType font (GID 0 = .notdef, GID 1 = blank).
/// Embedded as `/FontFile2` so Acrobat, Edge, Chrome, and Preview never warn about missing fonts.
fn glyphless_ttf() -> Vec<u8> {
    fn put_u16(v: &mut Vec<u8>, x: u16) {
        v.extend_from_slice(&x.to_be_bytes());
    }
    fn put_i16(v: &mut Vec<u8>, x: i16) {
        v.extend_from_slice(&x.to_be_bytes());
    }
    fn put_u32(v: &mut Vec<u8>, x: u32) {
        v.extend_from_slice(&x.to_be_bytes());
    }
    fn checksum(data: &[u8]) -> u32 {
        let mut sum = 0u32;
        for chunk in data.chunks(4) {
            let mut b = [0u8; 4];
            b[..chunk.len()].copy_from_slice(chunk);
            sum = sum.wrapping_add(u32::from_be_bytes(b));
        }
        sum
    }

    // 1. cmap: format 4 empty terminator segment (required by strict parsers)
    let mut cmap = Vec::new();
    put_u16(&mut cmap, 0); // version
    put_u16(&mut cmap, 1); // numTables
    put_u16(&mut cmap, 3); // platformID (Windows)
    put_u16(&mut cmap, 1); // encodingID (Unicode BMP)
    put_u32(&mut cmap, 12); // offset
    put_u16(&mut cmap, 4); // format 4
    put_u16(&mut cmap, 24); // length
    put_u16(&mut cmap, 0); // language
    put_u16(&mut cmap, 2); // segCountX2 = 1 * 2
    put_u16(&mut cmap, 2); // searchRange
    put_u16(&mut cmap, 0); // entrySelector
    put_u16(&mut cmap, 0); // rangeShift
    put_u16(&mut cmap, 0xFFFF); // endCode
    put_u16(&mut cmap, 0); // reservedPad
    put_u16(&mut cmap, 0xFFFF); // startCode
    put_u16(&mut cmap, 1); // idDelta
    put_u16(&mut cmap, 0); // idRangeOffset

    // 2. glyf: 2 zero-length glyphs (4 zero bytes so table is non-empty)
    let glyf = vec![0u8; 4];

    // 3. head (54 bytes)
    let mut head = Vec::with_capacity(54);
    put_u32(&mut head, 0x0001_0000); // version
    put_u32(&mut head, 0x0001_0000); // fontRevision
    put_u32(&mut head, 0); // checkSumAdjustment (patched below)
    put_u32(&mut head, 0x5F0F_3CF5); // magicNumber
    put_u16(&mut head, 0x000B); // flags
    put_u16(&mut head, 1000); // unitsPerEm
    head.extend_from_slice(&[0u8; 16]); // created + modified
    put_i16(&mut head, 0); // xMin
    put_i16(&mut head, -200); // yMin
    put_i16(&mut head, 500); // xMax
    put_i16(&mut head, 800); // yMax
    put_u16(&mut head, 0); // macStyle
    put_u16(&mut head, 8); // lowestRecPPEM
    put_i16(&mut head, 2); // fontDirectionHint
    put_i16(&mut head, 0); // indexToLocFormat (short)
    put_i16(&mut head, 0); // glyphDataFormat

    // 4. hhea (36 bytes)
    let mut hhea = Vec::with_capacity(36);
    put_u32(&mut hhea, 0x0001_0000);
    put_i16(&mut hhea, 800); // ascent
    put_i16(&mut hhea, -200); // descent
    put_i16(&mut hhea, 0); // lineGap
    put_u16(&mut hhea, 500); // advanceWidthMax
    put_i16(&mut hhea, 0); // minLeftSideBearing
    put_i16(&mut hhea, 0); // minRightSideBearing
    put_i16(&mut hhea, 500); // xMaxExtent
    put_i16(&mut hhea, 1); // caretSlopeRise
    put_i16(&mut hhea, 0); // caretSlopeRun
    put_i16(&mut hhea, 0); // caretOffset
    hhea.extend_from_slice(&[0u8; 8]); // reserved
    put_i16(&mut hhea, 0); // metricDataFormat
    put_u16(&mut hhea, 2); // numberOfHMetrics

    // 5. hmtx: 2 glyphs, advance 500, lsb 0
    let mut hmtx = Vec::with_capacity(8);
    for _ in 0..2 {
        put_u16(&mut hmtx, 500);
        put_i16(&mut hmtx, 0);
    }

    // 6. loca: 3 short offsets (all 0 -> 2 empty glyphs)
    let loca = vec![0u8; 6];

    // 7. maxp (32 bytes, v1.0, numGlyphs = 2)
    let mut maxp = vec![0u8; 32];
    maxp[0..4].copy_from_slice(&0x0001_0000u32.to_be_bytes());
    maxp[4..6].copy_from_slice(&2u16.to_be_bytes());

    // 8. name: PostScript name "HyprCaptureOCR"
    let ps_name: Vec<u8> = "HyprCaptureOCR".encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
    let mut name = Vec::new();
    put_u16(&mut name, 0); // format
    put_u16(&mut name, 1); // count
    put_u16(&mut name, 18); // stringOffset = 6 + 12
    put_u16(&mut name, 3); // platformID (Windows)
    put_u16(&mut name, 1); // encodingID (Unicode BMP)
    put_u16(&mut name, 0x0409); // languageID (en-US)
    put_u16(&mut name, 6); // nameID (PostScript name)
    put_u16(&mut name, ps_name.len() as u16);
    put_u16(&mut name, 0); // offset in string storage
    name.extend_from_slice(&ps_name);

    // 9. post (32 bytes, v3.0)
    let mut post = vec![0u8; 32];
    post[0..4].copy_from_slice(&0x0003_0000u32.to_be_bytes());

    // Assemble tables in strict alphabetical order.
    let tables: [([u8; 4], Vec<u8>); 9] = [
        (*b"cmap", cmap),
        (*b"glyf", glyf),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", maxp),
        (*b"name", name),
        (*b"post", post),
    ];

    let num = tables.len() as u16;
    let mut out = Vec::new();
    put_u32(&mut out, 0x0001_0000);
    put_u16(&mut out, num);
    put_u16(&mut out, 128); // searchRange = 8 * 16
    put_u16(&mut out, 3); // entrySelector = floor(log2(9))
    put_u16(&mut out, (num - 8) * 16); // rangeShift

    let mut offset = 12 + tables.len() * 16;
    let mut head_off = 0usize;
    for (tag, data) in &tables {
        if tag == b"head" {
            head_off = offset;
        }
        out.extend_from_slice(tag);
        put_u32(&mut out, checksum(data));
        put_u32(&mut out, offset as u32);
        put_u32(&mut out, data.len() as u32);
        offset += (data.len() + 3) & !3;
    }
    for (_, data) in &tables {
        out.extend_from_slice(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }
    let adj = 0xB1B0_AFBAu32.wrapping_sub(checksum(&out));
    out[head_off + 8..head_off + 12].copy_from_slice(&adj.to_be_bytes());
    out
}

/// Minimal PDF 1.4 object/xref writer.
struct Writer {
    objs: Vec<Option<Vec<u8>>>,
}
impl Writer {
    fn new() -> Self {
        Self { objs: vec![None] } // 1-based object IDs; slot 0 is unused.
    }
    fn reserve(&mut self) -> usize {
        let id = self.objs.len();
        self.objs.push(None);
        id
    }
    fn set_obj(&mut self, id: usize, body: &[u8]) {
        self.objs[id] = Some(body.to_vec());
    }
    fn add_obj(&mut self, body: &[u8]) -> usize {
        let id = self.reserve();
        self.set_obj(id, body);
        id
    }
    fn add_stream(&mut self, extra_dict: &str, data: &[u8]) -> usize {
        let mut buf = Vec::with_capacity(extra_dict.len() + data.len() + 64);
        if extra_dict.is_empty() {
            let _ = write!(&mut buf, "<< /Length {} >>\nstream\n", data.len());
        } else {
            let _ = write!(&mut buf, "<< {extra_dict} /Length {} >>\nstream\n", data.len());
        }
        buf.extend_from_slice(data);
        buf.extend_from_slice(b"\nendstream");
        let id = self.reserve();
        self.objs[id] = Some(buf);
        id
    }
    fn finish(self, root_id: usize) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
        let mut offsets = vec![0usize; self.objs.len()];
        for (id, body) in self.objs.iter().enumerate().skip(1) {
            offsets[id] = out.len();
            let _ = write!(&mut out, "{id} 0 obj\n");
            if let Some(b) = body {
                out.extend_from_slice(b);
            }
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref_pos = out.len();
        let _ = write!(&mut out, "xref\n0 {}\n0000000000 65535 f \n", self.objs.len());
        for &off in offsets.iter().skip(1) {
            let _ = write!(&mut out, "{off:010} 00000 n \n");
        }
        let _ = write!(
            &mut out,
            "trailer\n<< /Size {} /Root {root_id} 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            self.objs.len()
        );
        out
    }
}
