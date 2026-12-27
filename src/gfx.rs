//! Direct3D/Direct2D devices and a small drawing API. One set per thread that draws.
use crate::img::{Image, Rect, srgb_to_linear};
use anyhow::{Context, Result};
use half::f16;
use rayon::prelude::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;
use windows::core::{HSTRING, Interface, w};
use windows_numerics::{Matrix3x2, Vector2};

pub type Color = [f32; 4];
pub const fn rgb(v: u32) -> Color {
    [((v >> 16) & 255) as f32 / 255.0, ((v >> 8) & 255) as f32 / 255.0, (v & 255) as f32 / 255.0, 1.0]
}
pub fn alpha(c: Color, a: f32) -> Color {
    [c[0], c[1], c[2], c[3] * a]
}
/// `t` of `a` over `b`, the original's mixedColor.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    std::array::from_fn(|i| if i == 3 { 1.0 } else { a[i] * t + b[i] * (1.0 - t) })
}
pub fn luma(c: Color) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}
pub fn parse_color(s: &str) -> Option<Color> {
    let s = s.trim();
    let (hex, order) = if let Some(h) = s.strip_prefix("0x") {
        (h, 1)
    } else if let Some(h) = s.strip_prefix("rgba(") {
        (h.strip_suffix(')')?, 0)
    } else {
        (s.trim_start_matches('#'), 0)
    };
    let v = u32::from_str_radix(hex, 16).ok()?;
    match (hex.len(), order) {
        (6, _) => Some(rgb(v)),
        (8, 0) => Some(alpha(rgb(v >> 8), (v & 255) as f32 / 255.0)),
        (8, _) => Some(alpha(rgb(v & 0xffffff), (v >> 24) as f32 / 255.0)),
        _ => None,
    }
}
pub fn hex(c: Color) -> String {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut s = format!("#{:02x}{:02x}{:02x}", b(c[0]), b(c[1]), b(c[2]));
    if b(c[3]) != 255 {
        s += &format!("{:02x}", b(c[3]));
    }
    s
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}
impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn from_points(a: P, b: P) -> Self {
        Self::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs(), (a.1 - b.1).abs())
    }
    pub fn r(&self) -> f32 {
        self.x + self.w
    }
    pub fn b(&self) -> f32 {
        self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn center(&self) -> P {
        (self.cx(), self.cy())
    }
    pub fn has(&self, p: P) -> bool {
        p.0 >= self.x && p.1 >= self.y && p.0 < self.r() && p.1 < self.b()
    }
    pub fn inset(&self, d: f32) -> RectF {
        Self::new(self.x + d, self.y + d, self.w - 2.0 * d, self.h - 2.0 * d)
    }
    pub fn offset(&self, dx: f32, dy: f32) -> RectF {
        Self::new(self.x + dx, self.y + dy, self.w, self.h)
    }
    pub fn union(&self, o: &RectF) -> RectF {
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Self::new(x, y, self.r().max(o.r()) - x, self.b().max(o.b()) - y)
    }
    pub fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.r(), bottom: self.b() }
    }
    pub fn round_out(&self) -> Rect {
        let (x, y) = (self.x.floor() as i32, self.y.floor() as i32);
        Rect::new(x, y, self.r().ceil() as i32 - x, self.b().ceil() as i32 - y)
    }
}
impl From<Rect> for RectF {
    fn from(r: Rect) -> Self {
        Self::new(r.x as f32, r.y as f32, r.w as f32, r.h as f32)
    }
}
pub type P = (f32, f32);
pub fn v2(p: P) -> Vector2 {
    Vector2 { X: p.0, Y: p.1 }
}

pub struct Gpu {
    pub d3d: ID3D11Device,
    pub dxgi: IDXGIDevice,
    pub factory: ID2D1Factory1,
    pub d2d: ID2D1Device,
    pub dwrite: IDWriteFactory,
    /// The embedded Allo font family.
    fonts: Option<IDWriteFontCollection>,
    /// Used for resources and off-screen drawing.
    pub dc: ID2D1DeviceContext5,
    svgs: RefCell<HashMap<&'static str, ID2D1SvgDocument>>,
    formats: RefCell<HashMap<String, IDWriteTextFormat>>,
}

thread_local! {
    static GPU: RefCell<Option<Rc<Gpu>>> = const { RefCell::new(None) };
    static WIC: RefCell<Option<IWICImagingFactory>> = const { RefCell::new(None) };
}
pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}
/// Give back the memory that only open windows need.
pub fn rest() {
    if let Some(g) = GPU.with_borrow(|g| g.clone()) {
        g.svgs.borrow_mut().clear();
        g.formats.borrow_mut().clear();
        unsafe {
            g.d2d.ClearResources(0);
            if let Ok(d) = g.dxgi.cast::<IDXGIDevice3>() {
                d.Trim();
            }
        }
    }
    unsafe {
        use windows::Win32::System::{Memory::*, Threading::*};
        if let Ok(h) = GetProcessHeap() {
            HeapCompact(h, HEAP_FLAGS(0));
        }
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}
/// Run a job on a new thread that may use Direct3D and WIC.
/// Both must go before the thread ends: Windows frees thread data under the loader lock,
/// and the graphics driver waits for that same lock when it stops its own threads.
pub fn work(job: impl FnOnce() + Send + 'static) {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            GPU.take();
            WIC.take();
        }
    }
    std::thread::spawn(move || {
        com_init();
        let _clear = Clear;
        job();
    });
}
pub fn wic() -> IWICImagingFactory {
    WIC.with_borrow_mut(|w| {
        w.get_or_insert_with(|| unsafe {
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).expect("Windows Imaging is not available")
        })
        .clone()
    })
}
pub fn gpu() -> Rc<Gpu> {
    GPU.with_borrow_mut(|g| g.get_or_insert_with(|| Rc::new(Gpu::new().expect("Direct3D 11 is not available"))).clone())
}

fn embedded_fonts(dw: &IDWriteFactory) -> Result<IDWriteFontCollection> {
    const FILES: [&[u8]; 6] = [
        include_bytes!("../assets/fonts/Allo-Regular.otf"),
        include_bytes!("../assets/fonts/Allo-Medium.otf"),
        include_bytes!("../assets/fonts/Allo-SemiBold.otf"),
        include_bytes!("../assets/fonts/Allo-Bold.otf"),
        include_bytes!("../assets/fonts/Allo-Oblique.otf"),
        include_bytes!("../assets/fonts/Allo-BoldOblique.otf"),
    ];
    unsafe {
        let f: IDWriteFactory5 = dw.cast()?;
        let loader = f.CreateInMemoryFontFileLoader()?;
        f.RegisterFontFileLoader(&loader)?;
        let set = f.CreateFontSetBuilder()?;
        for b in FILES {
            set.AddFontFile(&loader.CreateInMemoryFontFileReference(&f, b.as_ptr().cast(), b.len() as u32, None)?)?;
        }
        Ok(f.CreateFontCollectionFromFontSet(&set.CreateFontSet()?)?.cast()?)
    }
}

pub fn new_d3d() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    unsafe {
        let mut last = None;
        for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
            let (mut dev, mut ctx) = (None, None);
            match D3D11CreateDevice(None, driver, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, Some(&mut ctx)) {
                Ok(()) => return Ok((dev.context("no device")?, ctx.context("no context")?)),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap().into())
    }
}

impl Gpu {
    fn new() -> Result<Gpu> {
        unsafe {
            let (d3d, _) = new_d3d()?;
            d3d.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true).ok().ok();
            let dxgi: IDXGIDevice = d3d.cast()?;
            // One frame in the queue, so the picture follows the hand.
            let _ = dxgi.cast::<IDXGIDevice1>()?.SetMaximumFrameLatency(1);
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d2d = factory.CreateDevice(&dxgi)?;
            let dc = d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?.cast()?;
            let dwrite = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let fonts = embedded_fonts(&dwrite).map_err(|e| crate::log(&format!("Allo is not available: {e}"))).ok();
            Ok(Gpu { d3d, dxgi, factory, d2d, dwrite, fonts, dc, svgs: Default::default(), formats: Default::default() })
        }
    }

    pub fn format(&self, f: &Font) -> IDWriteTextFormat {
        let key = format!("{f:?}");
        if let Some(t) = self.formats.borrow().get(&key) {
            return t.clone();
        }
        let own = if f.family == UI_FONT { self.fonts.as_ref() } else { None };
        let make = |family: &str| unsafe {
            self.dwrite.CreateTextFormat(
                &HSTRING::from(family),
                own,
                DWRITE_FONT_WEIGHT(f.weight),
                if f.italic { DWRITE_FONT_STYLE_ITALIC } else { DWRITE_FONT_STYLE_NORMAL },
                DWRITE_FONT_STRETCH_NORMAL,
                f.size.max(1.0),
                w!(""),
            )
        };
        let t = make(&f.family).or_else(|_| make("Segoe UI")).expect("no font");
        let mut map = self.formats.borrow_mut();
        if map.len() > 256 {
            map.clear();
        }
        map.insert(key, t.clone());
        t
    }
    pub fn layout(&self, text: &str, f: &Font, w: f32, h: f32, align: Align, wrap: bool) -> IDWriteTextLayout {
        unsafe {
            let t: Vec<u16> = text.encode_utf16().collect();
            let l = self.dwrite.CreateTextLayout(&t, &self.format(f), w.max(0.0), h.max(0.0)).expect("text layout");
            let _ = l.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = l.SetWordWrapping(if wrap { DWRITE_WORD_WRAPPING_EMERGENCY_BREAK } else { DWRITE_WORD_WRAPPING_NO_WRAP });
            l
        }
    }
    pub fn measure(&self, text: &str, f: &Font) -> (f32, f32) {
        let m = metrics(&self.layout(text, f, 100000.0, 100000.0, Align::Left, false));
        (m.widthIncludingTrailingWhitespace, m.height)
    }

    /// Upload an image. `hdr` is Some(SDR white in scRGB units) for a floating-point target.
    pub fn upload(&self, img: &Image, hdr: Option<f32>) -> Result<ID2D1Bitmap1> {
        unsafe {
            let size = D2D_SIZE_U { width: img.w as u32, height: img.h as u32 };
            let props = |format| D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                ..Default::default()
            };
            let float = |data: &[f16]| {
                self.dc.CreateBitmap(size, Some(data.as_ptr().cast()), img.w as u32 * 8, &props(DXGI_FORMAT_R16G16B16A16_FLOAT))
            };
            Ok(match (hdr, &img.hdr) {
                (None, _) => self.dc.CreateBitmap(size, Some(img.px.as_ptr().cast()), img.w as u32 * 4, &props(DXGI_FORMAT_B8G8R8A8_UNORM))?,
                (Some(_), Some(h)) => float(h)?,
                (Some(white), None) => float(&to_scrgb(img, white))?,
            })
        }
    }

    /// Draw off screen and read the pixels back.
    pub fn render(&self, w: i32, h: i32, hdr: Option<f32>, draw: impl FnOnce(&Canvas)) -> Result<Image> {
        unsafe {
            let format = if hdr.is_some() { DXGI_FORMAT_R16G16B16A16_FLOAT } else { DXGI_FORMAT_B8G8R8A8_UNORM };
            let bpp = if hdr.is_some() { 8usize } else { 4 };
            let size = D2D_SIZE_U { width: w as u32, height: h as u32 };
            let mut p = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
                ..Default::default()
            };
            // A device context can hold the whole picture up to 16384 px. Taller scroll captures render in bands.
            const BAND: i32 = 8192;
            let mut out = vec![0u8; w as usize * h as usize * bpp];
            let canvas = Canvas::new(self, self.d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?.cast()?, hdr);
            let band_h = h.min(BAND);
            let target = canvas.dc.CreateBitmap(D2D_SIZE_U { height: band_h as u32, ..size }, None, 0, &p)?;
            p.bitmapOptions = D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW;
            let read = canvas.dc.CreateBitmap(D2D_SIZE_U { height: band_h as u32, ..size }, None, 0, &p)?;
            canvas.dc.SetTarget(&target);
            // Record once, replay per band.
            let list = canvas.dc.CreateCommandList()?;
            canvas.dc.SetTarget(&list);
            canvas.dc.BeginDraw();
            draw(&canvas);
            canvas.dc.EndDraw(None, None)?;
            list.Close()?;
            canvas.dc.SetTarget(&target);
            let mut y = 0;
            while y < h {
                canvas.dc.BeginDraw();
                canvas.dc.SetTransform(&Matrix3x2::translation(0.0, -y as f32));
                canvas.dc.Clear(None);
                canvas.dc.DrawImage(&list, None, None, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
                canvas.dc.EndDraw(None, None)?;
                read.CopyFromBitmap(None, &target, None)?;
                let m = read.Map(D2D1_MAP_OPTIONS_READ)?;
                let row = w as usize * bpp;
                for r in 0..band_h.min(h - y) as usize {
                    let s = std::slice::from_raw_parts(m.bits.add(r * m.pitch as usize), row);
                    let o = (y as usize + r) * row;
                    out[o..o + row].copy_from_slice(s);
                }
                read.Unmap()?;
                y += band_h;
            }
            Ok(match hdr {
                None => Image::new(w, h, out),
                Some(white) => {
                    let f: Vec<f16> = out.chunks_exact(2).map(|b| f16::from_le_bytes([b[0], b[1]])).collect();
                    Image::from_hdr(w, h, f, white)
                }
            })
        }
    }
}

pub fn to_scrgb(img: &Image, white: f32) -> Vec<f16> {
    let lut: Vec<f32> = (0..256).map(|v| srgb_to_linear(v as f32 / 255.0) * white).collect();
    let row = img.w as usize * 4;
    let mut out = vec![f16::ZERO; row * img.h as usize];
    out.par_chunks_mut(row).zip(img.px.par_chunks(row)).for_each(|(o, s)| {
        for (o, p) in o.chunks_exact_mut(4).zip(s.chunks_exact(4)) {
            let a = p[3] as u32;
            if a == 0 {
                continue;
            }
            let un = |v: u8| lut[((v as u32 * 255 + a / 2) / a).min(255) as usize] * a as f32 / 255.0;
            o[0] = f16::from_f32(un(p[2]));
            o[1] = f16::from_f32(un(p[1]));
            o[2] = f16::from_f32(un(p[0]));
            o[3] = f16::from_f32(a as f32 / 255.0);
        }
    });
    out
}

pub fn metrics(l: &IDWriteTextLayout) -> DWRITE_TEXT_METRICS {
    let mut m = DWRITE_TEXT_METRICS::default();
    unsafe {
        let _ = l.GetMetrics(&mut m);
    }
    m
}

#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    pub family: String,
    pub size: f32,
    pub weight: i32,
    pub italic: bool,
}
pub const UI_FONT: &str = "Allo";
static ACTIVE_UI_FONT: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);

pub fn set_ui_font(family: &str) {
    let trimmed = family.trim();
    let val = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(UI_FONT) { None } else { Some(trimmed.to_string()) };
    if let Ok(mut g) = ACTIVE_UI_FONT.write() {
        *g = val;
    }
}
pub fn current_ui_font() -> String {
    ACTIVE_UI_FONT
        .read()
        .ok()
        .and_then(|g| g.clone())
        .unwrap_or_else(|| UI_FONT.to_string())
}
pub fn ui_font(size: f32) -> Font {
    Font { family: current_ui_font(), size, weight: 400, italic: false }
}
pub fn ui_medium(size: f32) -> Font {
    Font { weight: 500, ..ui_font(size) }
}
pub fn ui_bold(size: f32) -> Font {
    Font { weight: 600, ..ui_font(size) }
}

pub enum Seg {
    Line(P),
    Quad(P, P),
    Cubic(P, P, P),
}

/// A Direct2D target. Colours are sRGB; on an HDR target they become scRGB at SDR white.
pub struct Canvas<'a> {
    pub gpu: &'a Gpu,
    pub dc: ID2D1DeviceContext5,
    pub hdr: Option<f32>,
    /// Extra brightness for annotation ink on HDR targets.
    pub gain: Cell<f32>,
}
impl<'a> Canvas<'a> {
    pub fn new(gpu: &'a Gpu, dc: ID2D1DeviceContext5, hdr: Option<f32>) -> Self {
        unsafe {
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        }
        Self { gpu, dc, hdr, gain: Cell::new(1.0) }
    }
    pub fn brush(&self, c: Color) -> ID2D1SolidColorBrush {
        let c = self.color(c);
        unsafe { self.dc.CreateSolidColorBrush(&c, None).expect("brush") }
    }
    pub fn color(&self, c: Color) -> D2D1_COLOR_F {
        let f = |v: f32| match self.hdr {
            Some(white) => srgb_to_linear(v) * white * self.gain.get(),
            None => v,
        };
        D2D1_COLOR_F { r: f(c[0]), g: f(c[1]), b: f(c[2]), a: c[3] }
    }
    pub fn transform(&self) -> Matrix3x2 {
        let mut m = Matrix3x2::identity();
        unsafe { self.dc.GetTransform(&mut m) };
        m
    }
    pub fn set_transform(&self, m: &Matrix3x2) {
        unsafe { self.dc.SetTransform(m) };
    }
    /// Run `f` with `m` applied before the current transform.
    pub fn with(&self, m: Matrix3x2, f: impl FnOnce()) {
        let old = self.transform();
        self.set_transform(&(m * old));
        f();
        self.set_transform(&old);
    }
    pub fn clip(&self, r: RectF, f: impl FnOnce()) {
        unsafe {
            self.dc.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            f();
            self.dc.PopAxisAlignedClip();
        }
    }
    /// Group with an opacity and an optional geometry mask.
    pub fn layer(&self, opacity: f32, mask: Option<&ID2D1Geometry>, f: impl FnOnce()) {
        if opacity >= 0.999 && mask.is_none() {
            return f();
        }
        unsafe {
            let p = D2D1_LAYER_PARAMETERS1 {
                contentBounds: D2D_RECT_F { left: -1e7, top: -1e7, right: 1e7, bottom: 1e7 },
                geometricMask: std::mem::ManuallyDrop::new(mask.cloned()),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity,
                opacityBrush: std::mem::ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.PushLayer(&p, None);
            f();
            self.dc.PopLayer();
            drop(std::mem::ManuallyDrop::into_inner(p.geometricMask));
        }
    }
    /// Group clipped by a soft-feathered radial alpha mask (like Recordly/Loom circular webcam).
    pub fn feathered_circle(&self, r: RectF, opacity: f32, feather: f32, f: impl FnOnce()) {
        unsafe {
            let inner = (1.0 - feather.clamp(0.02, 0.35)).clamp(0.5, 0.98);
            let stops = [
                D2D1_GRADIENT_STOP { position: 0.0, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 } },
                D2D1_GRADIENT_STOP { position: inner, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 } },
                D2D1_GRADIENT_STOP { position: inner + (1.0 - inner) * 0.55, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.42 } },
                D2D1_GRADIENT_STOP { position: 1.0, color: D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.0 } },
            ];
            let rt: ID2D1RenderTarget = self.dc.cast().unwrap();
            let Ok(col) = rt.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else {
                let g = self.ellipse_geometry(r);
                self.layer(opacity, Some(&g), f);
                return;
            };
            let props = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center: v2(r.center()),
                gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 },
                radiusX: r.w * 0.5,
                radiusY: r.h * 0.5,
            };
            let Ok(radial) = rt.CreateRadialGradientBrush(&props, None, &col) else {
                let g = self.ellipse_geometry(r);
                self.layer(opacity, Some(&g), f);
                return;
            };
            let brush: ID2D1Brush = radial.cast().unwrap();
            let p = D2D1_LAYER_PARAMETERS1 {
                contentBounds: r.d2d(),
                geometricMask: std::mem::ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2::identity(),
                opacity,
                opacityBrush: std::mem::ManuallyDrop::new(Some(brush)),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.dc.PushLayer(&p, None);
            f();
            self.dc.PopLayer();
            drop(std::mem::ManuallyDrop::into_inner(p.opacityBrush));
        }
    }
    pub fn fill(&self, r: RectF, c: Color) {
        unsafe { self.dc.FillRectangle(&r.d2d(), &self.brush(c)) }
    }
    pub fn rrect(&self, r: RectF, rad: f32, c: Color) {
        unsafe { self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: rad, radiusY: rad }, &self.brush(c)) }
    }
    pub fn frame(&self, r: RectF, rad: f32, width: f32, c: Color) {
        unsafe { self.dc.DrawRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: rad, radiusY: rad }, &self.brush(c), width, None) }
    }
    pub fn line(&self, a: P, b: P, width: f32, c: Color) {
        unsafe { self.dc.DrawLine(v2(a), v2(b), &self.brush(c), width, None) }
    }
    pub fn circle(&self, p: P, r: f32, c: Color) {
        unsafe { self.dc.FillEllipse(&D2D1_ELLIPSE { point: v2(p), radiusX: r, radiusY: r }, &self.brush(c)) }
    }
    pub fn ring(&self, p: P, r: f32, width: f32, c: Color) {
        unsafe { self.dc.DrawEllipse(&D2D1_ELLIPSE { point: v2(p), radiusX: r, radiusY: r }, &self.brush(c), width, None) }
    }
    pub fn text(&self, s: &str, r: RectF, f: &Font, c: Color, align: Align) {
        let l = self.gpu.layout(s, f, r.w, r.h, align, false);
        unsafe {
            let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
            if let Ok(sign) = self.gpu.dwrite.CreateEllipsisTrimmingSign(&l) {
                let _ = l.SetTrimming(&trim, &sign);
            }
            self.dc.cast::<ID2D1RenderTarget>().unwrap().DrawTextLayout(v2((r.x, r.y)), &l, &self.brush(c), D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT);
        }
    }
    pub fn text_layout(&self, l: &IDWriteTextLayout, at: P, c: Color) {
        unsafe { self.dc.cast::<ID2D1RenderTarget>().unwrap().DrawTextLayout(v2(at), l, &self.brush(c), D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT) }
    }
    pub fn bitmap(&self, b: &ID2D1Bitmap1, dst: RectF, src: Option<RectF>, opacity: f32, smooth: bool) {
        unsafe {
            let mode = if smooth { D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC } else { D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR };
            let src = src.map(|s| s.d2d());
            self.dc.DrawBitmap(b, Some(&dst.d2d()), opacity, mode, src.as_ref().map(|s| s as *const _), None);
        }
    }
    pub fn image(&self, img: &Image, dst: RectF, opacity: f32) {
        if let Ok(b) = self.gpu.upload(img, self.hdr) {
            self.bitmap(&b, dst, None, opacity, true);
        }
    }
    pub fn geometry(&self, start: P, segs: &[Seg], closed: bool) -> ID2D1Geometry {
        self.geometry_multi(&[(start, segs, closed)])
    }
    pub fn geometry_multi(&self, figs: &[(P, &[Seg], bool)]) -> ID2D1Geometry {
        unsafe {
            let g = self.gpu.factory.CreatePathGeometry().expect("path");
            let s = g.Open().expect("sink");
            for (start, segs, closed) in figs {
                s.BeginFigure(v2(*start), D2D1_FIGURE_BEGIN_FILLED);
                for seg in *segs {
                    match *seg {
                        Seg::Line(p) => s.AddLine(v2(p)),
                        Seg::Quad(c, p) => s.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: v2(c), point2: v2(p) }),
                        Seg::Cubic(a, b, p) => s.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v2(a), point2: v2(b), point3: v2(p) }),
                    }
                }
                s.EndFigure(if *closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
            }
            let _ = s.Close();
            g.cast().unwrap()
        }
    }
    pub fn rrect_geometry(&self, r: RectF, rad: f32) -> ID2D1Geometry {
        unsafe {
            self.gpu.factory.CreateRoundedRectangleGeometry(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: rad, radiusY: rad }).expect("geometry").cast().unwrap()
        }
    }
    pub fn ellipse_geometry(&self, r: RectF) -> ID2D1Geometry {
        unsafe {
            self.gpu.factory.CreateEllipseGeometry(&D2D1_ELLIPSE { point: v2(r.center()), radiusX: r.w / 2.0, radiusY: r.h / 2.0 }).expect("geometry").cast().unwrap()
        }
    }
    /// `outer` minus every hole.
    pub fn fill_outside(&self, outer: RectF, holes: &[ID2D1Geometry], c: Color) {
        unsafe {
            let mut all: Vec<Option<ID2D1Geometry>> = vec![Some(self.rrect_geometry(outer, 0.0))];
            all.extend(holes.iter().cloned().map(Some));
            if let Ok(g) = self.gpu.factory.CreateGeometryGroup(D2D1_FILL_MODE_ALTERNATE, &all) {
                self.dc.FillGeometry(&g, &self.brush(c), None);
            }
        }
    }
    pub fn fill_geo(&self, g: &ID2D1Geometry, c: Color) {
        unsafe { self.dc.FillGeometry(g, &self.brush(c), None) }
    }
    /// dash: 0 solid, 1 dash, 2 dot, 3 dash-dot, 4 dash-dot-dot.
    pub fn stroke_geo(&self, g: &ID2D1Geometry, width: f32, dash: u8, flat: bool, c: Color) {
        unsafe { self.dc.DrawGeometry(g, &self.brush(c), width, &self.stroke_style(dash, flat)) }
    }
    pub fn stroke_style(&self, dash: u8, flat: bool) -> ID2D1StrokeStyle {
        let cap = if flat { D2D1_CAP_STYLE_FLAT } else { D2D1_CAP_STYLE_ROUND };
        let p = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: cap,
            endCap: cap,
            dashCap: if dash == 2 { D2D1_CAP_STYLE_ROUND } else { D2D1_CAP_STYLE_FLAT },
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 10.0,
            dashStyle: [D2D1_DASH_STYLE_SOLID, D2D1_DASH_STYLE_DASH, D2D1_DASH_STYLE_DOT, D2D1_DASH_STYLE_DASH_DOT, D2D1_DASH_STYLE_DASH_DOT_DOT][dash.min(4) as usize],
            dashOffset: 0.0,
        };
        unsafe { self.gpu.factory.cast::<ID2D1Factory>().unwrap().CreateStrokeStyle(&p, None).expect("stroke style") }
    }
    pub fn gradient(&self, r: RectF, from: P, to: P, stops: &[(f32, Color)]) {
        self.gradient_rrect(r, 0.0, from, to, stops)
    }
    pub fn gradient_rrect(&self, r: RectF, rad: f32, from: P, to: P, stops: &[(f32, Color)]) {
        unsafe {
            let s: Vec<_> = stops.iter().map(|(p, c)| D2D1_GRADIENT_STOP { position: *p, color: self.color(*c) }).collect();
            let rt: ID2D1RenderTarget = self.dc.cast().unwrap();
            let Ok(col) = rt.CreateGradientStopCollection(&s, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else { return };
            let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v2(from), endPoint: v2(to) };
            if let Ok(b) = rt.CreateLinearGradientBrush(&p, None, &col) {
                self.dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: rad, radiusY: rad }, &b);
            }
        }
    }
    /// An icon from `tools/icons.py`, tinted, centred in `r`.
    pub fn icon(&self, name: &'static str, r: RectF, size: f32, rot: f32, c: Color) {
        unsafe {
            let doc = {
                let mut m = self.gpu.svgs.borrow_mut();
                match m.get(name) {
                    Some(d) => d.clone(),
                    None => {
                        let Some(src) = icon_source(name) else { return };
                        let Some(st) = windows::Win32::UI::Shell::SHCreateMemStream(Some(src.as_bytes())) else { return };
                        let Ok(d) = self.dc.CreateSvgDocument(&st, D2D_SIZE_F { width: 24.0, height: 24.0 }) else { return };
                        m.insert(name, d.clone());
                        d
                    }
                }
            };
            if let Ok(root) = doc.GetRoot() {
                let col = self.color([c[0], c[1], c[2], 1.0]);
                let _ = root.SetAttributeValue2(w!("fill"), D2D1_SVG_ATTRIBUTE_POD_TYPE_COLOR, &col as *const _ as *const _, size_of::<D2D1_COLOR_F>() as u32);
            }
            let k = size / 24.0;
            let m = Matrix3x2::translation(-12.0, -12.0) * Matrix3x2::scale(k, k) * Matrix3x2::rotation(rot) * Matrix3x2::translation(r.cx(), r.cy());
            self.layer(c[3], None, || self.with(m, || self.dc.DrawSvgDocument(&doc)));
        }
    }
    /// Draw `content` with a blurred shadow behind it.
    pub fn shadow(&self, blur: f32, offset: P, c: Color, content: impl FnOnce(&Canvas)) {
        unsafe {
            let Ok(list) = self.dc.CreateCommandList() else { return };
            let Ok(sub) = self.gpu.d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE) else { return };
            let sub = Canvas::new(self.gpu, sub.cast().unwrap(), self.hdr);
            sub.dc.SetTarget(&list);
            sub.dc.BeginDraw();
            content(&sub);
            let _ = sub.dc.EndDraw(None, None);
            let _ = list.Close();
            if let Ok(e) = self.dc.CreateEffect(&CLSID_D2D1Shadow) {
                e.SetInput(0, &list, true);
                let c = self.color(c);
                let _ = e.SetValue(D2D1_SHADOW_PROP_BLUR_STANDARD_DEVIATION.0 as u32, D2D1_PROPERTY_TYPE_FLOAT, &blur.to_le_bytes());
                let v: [f32; 4] = [c.r, c.g, c.b, c.a];
                let bytes = std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), 16);
                let _ = e.SetValue(D2D1_SHADOW_PROP_COLOR.0 as u32, D2D1_PROPERTY_TYPE_VECTOR4, bytes);
                if let Ok(out) = e.GetOutput() {
                    self.dc.DrawImage(&out, Some(&v2(offset)), None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
                }
            }
            self.dc.DrawImage(&list, None, None, D2D1_INTERPOLATION_MODE_LINEAR, D2D1_COMPOSITE_MODE_SOURCE_OVER);
        }
    }
}

macro_rules! icons {
    ($($n:literal)*) => {
        fn icon_source(name: &str) -> Option<&'static str> {
            match name { $($n => Some(include_str!(concat!("../assets/icons/", $n, "_24px.svg"))),)* _ => None }
        }
    };
}
icons! {
    "arrow_selector_tool" "blur_on" "center_focus_strong" "check" "circle" "circle_fill1" "close" "cloud_upload" "counter_1" "crop_square"
    "dark_mode" "delete" "edit" "fit_screen" "grid_view" "horizontal_rule" "ink_highlighter" "keyboard_arrow_down" "light_mode"
    "more_horiz" "north_east" "open_in_full" "push_pin" "radio_button_checked" "rectangle" "rectangle_fill1" "redo"
    "restart_alt" "rounded_corner" "save" "screenshot_monitor" "select_all" "select_window" "swap_calls" "swap_vert" "ruler_h" "ruler_v" "add_capture" "remove" "hide_text" "play" "pause" "text_fields"
    "trending_up" "undo" "chat_bubble" "content_cut" "crop" "image" "mood" "ads_click" "ink_eraser" "lens_blur" "zoom_in"
    "content_copy" "clone" "auto_fix_high" "tune" "folder_open" "mic" "videocam" "volume_up" "stop" "flip"
    "rotate_right" "rotate_left" "format_bold" "format_italic" "format_align_left" "format_align_center" "format_align_right"
    "document_scanner" "wallpaper" "add" "print" "gesture" "highlight" "content_paste" "file_open" "flip_to_front" "flip_to_back"
    "star" "aspect_ratio" "search" "note_add" "keyboard"
}
