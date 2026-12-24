//! CPU images. `px` is always 8-bit premultiplied BGRA (sRGB). `hdr`, when set,
//! holds the same picture as premultiplied linear scRGB half floats (1.0 = 80 nits).
use crate::gfx::wic;
use anyhow::{Context, Result, bail};
use half::f16;
use half::slice::HalfFloatSliceExt;
use rayon::prelude::*;
use std::path::Path;
use std::sync::Arc;
use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE};
use windows::Win32::Graphics::Imaging::*;
use windows::core::{GUID, HSTRING, Interface};

pub const MAX_PIXELS: i64 = 64 * 1024 * 1024;
pub const MAX_SIDE: i32 = 32768;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}
impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub fn from_points(a: (i32, i32), b: (i32, i32)) -> Self {
        Self::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
    }
    pub fn r(&self) -> i32 {
        self.x + self.w
    }
    pub fn b(&self) -> i32 {
        self.y + self.h
    }
    pub fn empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn has(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.r() && y < self.b()
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        Rect::new(x, y, (self.r().min(o.r()) - x).max(0), (self.b().min(o.b()) - y).max(0))
    }
    pub fn union(&self, o: &Rect) -> Rect {
        if self.empty() {
            return *o;
        }
        if o.empty() {
            return *self;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Rect::new(x, y, self.r().max(o.r()) - x, self.b().max(o.b()) - y)
    }
    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }
    pub fn inflate(&self, d: i32) -> Rect {
        Rect::new(self.x - d, self.y - d, self.w + 2 * d, self.h + 2 * d)
    }
}

#[derive(Clone, Default)]
pub struct Image {
    pub w: i32,
    pub h: i32,
    pub px: Arc<Vec<u8>>,
    pub hdr: Option<Arc<Vec<f16>>>,
}

pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
}
pub fn linear_to_srgb(v: f32) -> f32 {
    if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// Shoulder that keeps SDR content unchanged up to 0.8 and rolls highlights off smoothly.
pub fn shoulder(v: f32) -> f32 {
    const K: f32 = 0.8;
    if v <= K { v } else { K + (1.0 - K) * (1.0 - (-(v - K) / (1.0 - K)).exp()) }
}

impl Image {
    pub fn new(w: i32, h: i32, px: Vec<u8>) -> Self {
        debug_assert_eq!(px.len(), (w * h * 4) as usize);
        Self { w, h, px: Arc::new(px), hdr: None }
    }
    pub fn blank(w: i32, h: i32) -> Self {
        Self::new(w, h, vec![0; w as usize * h as usize * 4])
    }
    pub fn filled(w: i32, h: i32, bgra: [u8; 4]) -> Self {
        Self::new(w, h, bgra.repeat(w as usize * h as usize))
    }
    pub fn rect(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn stride(&self) -> usize {
        self.w as usize * 4
    }
    pub fn at(&self, x: i32, y: i32) -> [u8; 4] {
        let i = (y as usize * self.w as usize + x as usize) * 4;
        [self.px[i], self.px[i + 1], self.px[i + 2], self.px[i + 3]]
    }
    pub fn sdr(&self) -> Image {
        Image { hdr: None, ..self.clone() }
    }

    /// Build the SDR picture from scRGB floats. `white` is the scRGB value of SDR white.
    pub fn from_hdr(w: i32, h: i32, hdr: Vec<f16>, white: f32) -> Self {
        let row = w as usize * 4;
        let mut px = vec![0u8; row * h as usize];
        px.par_chunks_mut(row).zip(hdr.par_chunks(row)).for_each(|(out, src)| {
            let mut f = vec![0f32; row];
            src.convert_to_f32_slice(&mut f);
            for (o, s) in out.chunks_exact_mut(4).zip(f.chunks_exact(4)) {
                let a = s[3].clamp(0.0, 1.0);
                let peak = (s[0].max(s[1]).max(s[2]) / white).max(0.0);
                // Scale by the peak channel, so the hue survives; clip out-of-gamut negatives.
                let k = if peak > 0.8 { shoulder(peak) / peak / white } else { 1.0 / white };
                for (c, i) in [(2usize, 0usize), (1, 1), (0, 2)] {
                    o[i] = (linear_to_srgb((s[c] * k).clamp(0.0, 1.0)) * 255.0 + 0.5) as u8;
                }
                o[3] = (a * 255.0 + 0.5) as u8;
            }
        });
        Self { w, h, px: Arc::new(px), hdr: Some(Arc::new(hdr)) }
    }

    /// Fill round corners with the pixels next to them, row by row.
    pub fn square_corners(&mut self, radius: f32) {
        fn fill<T: Copy>(v: &mut [T], w: usize, h: usize, radius: f32) {
            for i in 0..(radius.ceil() as usize).min(h / 2) {
                let d = radius - i as f32 - 0.5;
                // Two more pixels, to step over the soft edge.
                let n = ((radius - (radius * radius - d * d).max(0.0).sqrt()).ceil() as usize + 2).min(w / 2);
                for y in [i, h - 1 - i] {
                    let row = &mut v[y * w * 4..(y + 1) * w * 4];
                    for x in 0..n {
                        row.copy_within(n * 4..n * 4 + 4, x * 4);
                        row.copy_within((w - 1 - n) * 4..(w - n) * 4, (w - 1 - x) * 4);
                    }
                }
            }
        }
        let (w, h) = (self.w as usize, self.h as usize);
        fill(Arc::make_mut(&mut self.px).as_mut_slice(), w, h, radius);
        if let Some(f) = &mut self.hdr {
            fill(Arc::make_mut(f).as_mut_slice(), w, h, radius);
        }
    }
    pub fn crop(&self, r: Rect) -> Image {
        let r = r.intersect(&self.rect());
        if r == self.rect() {
            return self.clone();
        }
        fn take<T: Copy>(src: &[T], w: usize, r: Rect) -> Vec<T> {
            let mut out = Vec::with_capacity(r.w as usize * r.h as usize * 4);
            for y in r.y..r.b() {
                let i = (y as usize * w + r.x as usize) * 4;
                out.extend_from_slice(&src[i..i + r.w as usize * 4]);
            }
            out
        }
        Image {
            w: r.w,
            h: r.h,
            px: Arc::new(take(&self.px, self.w as usize, r)),
            hdr: self.hdr.as_ref().map(|h| Arc::new(take(h, self.w as usize, r))),
        }
    }

    /// Copy `src` into self at x,y without blending.
    pub fn blit(&mut self, src: &Image, x: i32, y: i32) {
        let d = Rect::new(x, y, src.w, src.h).intersect(&self.rect());
        if d.empty() {
            return;
        }
        fn put<T: Copy>(dst: &mut [T], dw: usize, src: &[T], sw: usize, d: Rect, sx: i32, sy: i32) {
            for row in 0..d.h {
                let di = ((d.y + row) as usize * dw + d.x as usize) * 4;
                let si = ((sy + row) as usize * sw + sx as usize) * 4;
                let n = d.w as usize * 4;
                dst[di..di + n].copy_from_slice(&src[si..si + n]);
            }
        }
        let (sx, sy, dw, sw) = (d.x - x, d.y - y, self.w as usize, src.w as usize);
        put(Arc::make_mut(&mut self.px).as_mut_slice(), dw, &src.px, sw, d, sx, sy);
        if let (Some(dst), Some(s)) = (self.hdr.as_mut(), src.hdr.as_ref()) {
            put(Arc::make_mut(dst).as_mut_slice(), dw, s, sw, d, sx, sy);
        }
    }

    fn wic_bitmap(&self) -> Result<IWICBitmap> {
        unsafe {
            Ok(wic().CreateBitmapFromMemory(self.w as u32, self.h as u32, &GUID_WICPixelFormat32bppPBGRA, self.w as u32 * 4, &self.px)?)
        }
    }

    pub fn scaled(&self, w: i32, h: i32) -> Result<Image> {
        let (w, h) = (w.max(1), h.max(1));
        if (w, h) == (self.w, self.h) {
            return Ok(self.sdr());
        }
        unsafe {
            let s = wic().CreateBitmapScaler()?;
            s.Initialize(&self.wic_bitmap()?, w as u32, h as u32, WICBitmapInterpolationModeHighQualityCubic)?;
            let mut out = vec![0u8; w as usize * h as usize * 4];
            s.CopyPixels(std::ptr::null(), w as u32 * 4, &mut out)?;
            Ok(Image::new(w, h, out))
        }
    }

    pub fn from_source(src: &IWICBitmapSource) -> Result<Image> {
        unsafe {
            let c = wic().CreateFormatConverter()?;
            c.Initialize(src, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            let (mut w, mut h) = (0, 0);
            c.GetSize(&mut w, &mut h)?;
            if w == 0 || h == 0 || w as i64 * h as i64 > MAX_PIXELS * 4 {
                bail!("The image size {w} x {h} is not supported");
            }
            let mut out = vec![0u8; w as usize * h as usize * 4];
            c.CopyPixels(std::ptr::null(), w * 4, &mut out)?;
            Ok(Image::new(w as i32, h as i32, out))
        }
    }
    pub fn load(path: &Path) -> Result<Image> {
        unsafe {
            let d = wic()
                .CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
                .with_context(|| format!("Cannot open {}", path.display()))?;
            Self::from_source(&d.GetFrame(0)?.cast()?)
        }
    }
    pub fn decode(bytes: &[u8]) -> Result<Image> {
        unsafe {
            let s = wic().CreateStream()?;
            s.InitializeFromMemory(bytes)?;
            let d = wic().CreateDecoderFromStream(&s, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
            Self::from_source(&d.GetFrame(0)?.cast()?)
        }
    }

    fn encode_to(&self, stream: &IWICStream, container: &GUID) -> Result<()> {
        unsafe {
            let enc = wic().CreateEncoder(container, std::ptr::null())?;
            enc.Initialize(stream, WICBitmapEncoderNoCache)?;
            let (mut frame, mut props) = (None, None);
            enc.CreateNewFrame(&mut frame, &mut props)?;
            let frame = frame.context("no frame")?;
            frame.Initialize(None)?;
            frame.SetSize(self.w as u32, self.h as u32)?;
            let has_alpha = self.px.par_chunks(1 << 16).any(|c| c.chunks_exact(4).any(|p| p[3] != 255));
            let mut fmt = if *container == GUID_ContainerFormatPng && has_alpha { GUID_WICPixelFormat32bppBGRA } else { GUID_WICPixelFormat24bppBGR };
            frame.SetPixelFormat(&mut fmt)?;
            // WIC converts from premultiplied to the encoder's straight format.
            let conv = wic().CreateFormatConverter()?;
            conv.Initialize(&self.wic_bitmap()?, &fmt, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;
            frame.WriteSource(&conv, std::ptr::null())?;
            frame.Commit()?;
            enc.Commit()?;
        }
        Ok(())
    }
    pub fn png(&self) -> Result<Vec<u8>> {
        unsafe {
            let mem = windows::Win32::UI::Shell::SHCreateMemStream(None).context("no memory stream")?;
            let s = wic().CreateStream()?;
            s.InitializeFromIStream(&mem)?;
            self.encode_to(&s, &GUID_ContainerFormatPng)?;
            use windows::Win32::System::Com::*;
            let mut stat = STATSTG::default();
            mem.Stat(&mut stat, STATFLAG_NONAME)?;
            mem.Seek(0, STREAM_SEEK_SET, None)?;
            let mut out = vec![0u8; stat.cbSize as usize];
            let mut got = 0u32;
            mem.Read(out.as_mut_ptr().cast(), out.len() as u32, Some(&mut got)).ok()?;
            out.truncate(got as usize);
            Ok(out)
        }
    }
    /// The extension chooses the format: png, jpg, bmp, tif. The file appears only when complete.
    pub fn save(&self, path: &Path) -> Result<()> {
        let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        let fmt = match ext.as_str() {
            "jpg" | "jpeg" => GUID_ContainerFormatJpeg,
            "bmp" => GUID_ContainerFormatBmp,
            "tif" | "tiff" => GUID_ContainerFormatTiff,
            _ => GUID_ContainerFormatPng,
        };
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).with_context(|| format!("Cannot create {}", d.display()))?;
        }
        let tmp = path.with_extension(format!("{ext}.part"));
        let r = (|| -> Result<()> {
            unsafe {
                let s = wic().CreateStream()?;
                s.InitializeFromFilename(&HSTRING::from(tmp.as_path()), GENERIC_WRITE.0)?;
                self.encode_to(&s, &fmt)?;
            }
            Ok(())
        })();
        if let Err(e) = r {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.context(format!("Cannot save {}", path.display())));
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Straight-alpha f32 pixels in RGBA order, 0..255. Image effects work on these.
    pub fn to_f32(&self) -> Vec<[f32; 4]> {
        self.px
            .par_chunks_exact(4)
            .map(|p| {
                let a = p[3] as f32;
                let k = if p[3] == 0 { 0.0 } else { 255.0 / a };
                [p[2] as f32 * k, p[1] as f32 * k, p[0] as f32 * k, a]
            })
            .collect()
    }
    pub fn from_f32(w: i32, h: i32, f: &[[f32; 4]]) -> Image {
        let mut px = vec![0u8; f.len() * 4];
        px.par_chunks_exact_mut(4).zip(f.par_iter()).for_each(|(o, p)| {
            let a = p[3].clamp(0.0, 255.0);
            let k = a / 255.0;
            o[0] = (p[2].clamp(0.0, 255.0) * k + 0.5) as u8;
            o[1] = (p[1].clamp(0.0, 255.0) * k + 0.5) as u8;
            o[2] = (p[0].clamp(0.0, 255.0) * k + 0.5) as u8;
            o[3] = (a + 0.5) as u8;
        });
        Image::new(w, h, px)
    }
}
