//! Annotations: data, geometry, hit tests and drawing. Coordinates are native image pixels.
use crate::gfx::*;
use crate::img::{Image, Rect, srgb_to_linear};
use half::f16;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::core::Interface;
use windows_numerics::Matrix3x2;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum Tool {
    Select,
    Rect,
    Ellipse,
    Line,
    Arrow,
    Pen,
    Highlighter,
    Marker,
    Text,
    Balloon,
    Step,
    Image,
    Emoji,
    Cursor,
    Clone,
    Eraser,
    Blur,
    Mosaic,
    /// Fill an area from its edges, or only the text in it.
    Remove,
    /// A measured distance.
    Ruler,
    Magnify,
    Spotlight,
    Crop,
    CutOut,
}
impl Tool {
    /// Shapes made of two corner points.
    pub fn boxed(self) -> bool {
        use Tool::*;
        matches!(self, Rect | Ellipse | Marker | Text | Balloon | Image | Emoji | Cursor | Clone | Blur | Mosaic | Remove | Magnify | Spotlight)
    }
    pub fn stroke(self) -> bool {
        use Tool::*;
        matches!(self, Rect | Ellipse | Line | Arrow | Pen | Highlighter | Eraser | Balloon | Magnify | Step | Image | Ruler)
    }
    pub fn fills(self) -> bool {
        matches!(self, Tool::Rect | Tool::Ellipse | Tool::Balloon | Tool::Step)
    }
    pub fn texty(self) -> bool {
        matches!(self, Tool::Text | Tool::Balloon)
    }
    pub fn freehand(self) -> bool {
        matches!(self, Tool::Pen | Tool::Highlighter | Tool::Eraser)
    }
    pub fn curved(self) -> bool {
        matches!(self, Tool::Line | Tool::Arrow | Tool::Ruler)
    }
    /// (label, low, high, default) of the tool's strength setting.
    pub fn amount(self) -> Option<(&'static str, f32, f32, f32)> {
        match self {
            Tool::Blur => Some(("Blur radius", 1.0, 80.0, 18.0)),
            Tool::Mosaic => Some(("Block size", 3.0, 72.0, 12.0)),
            Tool::Magnify => Some(("Zoom", 1.0, 8.0, 2.0)),
            Tool::Spotlight => Some(("Darkness", 10.0, 95.0, 59.0)),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Style {
    pub color: Color,
    pub fill: Color,
    pub text: Color,
    pub width: f32,
    pub dash: u8,
    pub radius: f32,
    pub shadow: bool,
    pub shadow_color: Color,
    pub shadow_blur: f32,
    pub shadow_offset: P,
    /// 0 classic, 1 modern, 2 double, 3 basic, 4 line.
    pub arrow: u8,
    pub font: String,
    pub size: f32,
    pub bold: bool,
    pub italic: bool,
    pub align: u8,
    pub amount: f32,
    pub steps: u8,
    pub ellipse: bool,
    pub opacity: f32,
    pub gain: f32,
    /// Remove: hide text and keep the rest.
    pub text_only: bool,
}
impl Default for Style {
    fn default() -> Self {
        Self {
            color: rgb(0xff5252),
            fill: [0.0; 4],
            text: rgb(0xffffff),
            width: 4.0,
            dash: 0,
            radius: 0.0,
            shadow: false,
            shadow_color: alpha(rgb(0), 0.5),
            shadow_blur: 4.0,
            shadow_offset: (3.0, 3.0),
            arrow: 0,
            font: UI_FONT.into(),
            size: 28.0,
            bold: false,
            italic: false,
            align: 0,
            amount: 0.0,
            steps: 0,
            ellipse: true,
            opacity: 1.0,
            gain: 1.0,
            text_only: false,
        }
    }
}
impl Style {
    pub fn for_tool(t: Tool) -> Self {
        let mut s = Style { amount: t.amount().map_or(0.0, |a| a.3), ..Default::default() };
        match t {
            Tool::Highlighter => {
                s.color = rgb(0xffd43b);
                s.width = 20.0;
            }
            Tool::Marker => s.color = rgb(0xffe94d),
            Tool::Eraser => s.width = 24.0,
            Tool::Text => {
                s.text = rgb(0xff5252);
                s.bold = true;
            }
            Tool::Balloon => {
                s.fill = rgb(0xffffff);
                s.color = rgb(0x1c1c1e);
                s.text = rgb(0x1c1c1e);
                s.width = 2.0;
                s.radius = 10.0;
                s.size = 20.0;
                s.align = 1;
            }
            Tool::Step => {
                s.fill = rgb(0xff5252);
                s.color = rgb(0xffffff);
                s.width = 0.0;
                s.size = 28.0;
            }
            Tool::Magnify => {
                s.color = rgb(0xffffff);
                s.width = 2.0;
                s.radius = 8.0;
            }
            Tool::Image => s.width = 0.0,
            Tool::Ruler => {
                s.width = 2.0;
                s.size = 14.0;
            }
            _ => {}
        }
        s
    }
    pub fn font(&self) -> Font {
        Font { family: self.font.clone(), size: self.size.max(1.0), weight: if self.bold { 700 } else { 400 }, italic: self.italic }
    }
    pub fn align(&self) -> Align {
        [Align::Left, Align::Center, Align::Right][self.align.min(2) as usize]
    }
}

#[derive(Clone, Debug)]
pub struct Ann {
    pub id: u64,
    pub tool: Tool,
    pub style: Style,
    pub pts: Vec<P>,
    pub rot: f32,
    pub text: String,
    /// Text box follows its text until the user resizes it.
    pub auto: bool,
    pub number: i32,
    pub tail: Option<P>,
    pub curve: Option<P>,
    pub img: Option<Picture>,
}
#[derive(Clone)]
pub struct Picture(pub Arc<Image>);
impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{}", self.0.w, self.0.h)
    }
}

pub fn dist(a: P, b: P) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}
pub fn seg_dist(p: P, a: P, b: P) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l = dx * dx + dy * dy;
    let t = if l == 0.0 { 0.0 } else { (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l).clamp(0.0, 1.0) };
    dist(p, (a.0 + t * dx, a.1 + t * dy))
}
pub fn rotate(p: P, c: P, deg: f32) -> P {
    if deg == 0.0 {
        return p;
    }
    let (s, k) = deg.to_radians().sin_cos();
    let (x, y) = (p.0 - c.0, p.1 - c.1);
    (c.0 + x * k - y * s, c.1 + x * s + y * k)
}
fn in_tri(p: P, a: P, b: P, c: P) -> bool {
    let s = |p: P, q: P, r: P| (p.0 - r.0) * (q.1 - r.1) - (q.0 - r.0) * (p.1 - r.1);
    let d = [s(p, a, b), s(p, b, c), s(p, c, a)];
    !(d.iter().any(|v| *v < 0.0) && d.iter().any(|v| *v > 0.0))
}

pub fn step_text(n: i32, kind: u8) -> String {
    if n <= 0 || kind == 0 {
        return n.to_string();
    }
    let upper = if kind <= 2 {
        let (mut n, mut s) = (n, String::new());
        while n > 0 {
            n -= 1;
            s.insert(0, (b'A' + (n % 26) as u8) as char);
            n /= 26;
        }
        s
    } else {
        const R: [(i32, &str); 13] =
            [(1000, "M"), (900, "CM"), (500, "D"), (400, "CD"), (100, "C"), (90, "XC"), (50, "L"), (40, "XL"), (10, "X"), (9, "IX"), (5, "V"), (4, "IV"), (1, "I")];
        let (mut n, mut s) = (n, String::new());
        for (v, t) in R {
            while n >= v {
                s += t;
                n -= v;
            }
        }
        s
    };
    if kind % 2 == 1 { upper } else { upper.to_lowercase() }
}

impl Ann {
    pub fn new(id: u64, tool: Tool, style: Style, p: P) -> Self {
        let pts = if tool == Tool::Step || tool.freehand() { vec![p] } else { vec![p, p] };
        Self { id, tool, style, pts, rot: 0.0, text: String::new(), auto: tool == Tool::Text, number: 1, tail: None, curve: None, img: None }
    }
    pub fn step_radius(&self) -> f32 {
        let f = Font { size: self.style.size * 0.6, weight: 700, ..self.style.font() };
        let (w, h) = gpu().measure(&step_text(self.number, self.style.steps), &f);
        (w.max(h) * 0.5 + (self.style.size * 0.25).max(5.0)).max(self.style.size * 0.7).max(12.0)
    }
    /// Unrotated box.
    pub fn bounds(&self) -> RectF {
        if self.tool == Tool::Step {
            let r = self.step_radius();
            return RectF::new(self.pts[0].0 - r, self.pts[0].1 - r, r * 2.0, r * 2.0);
        }
        let mut r = RectF::new(self.pts[0].0, self.pts[0].1, 0.0, 0.0);
        for p in self.pts.iter().chain(self.curve.iter()) {
            r = r.union(&RectF::new(p.0, p.1, 0.0, 0.0));
        }
        r
    }
    pub fn mid(&self) -> P {
        let (a, b) = (self.pts[0], *self.pts.last().unwrap());
        ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0)
    }
    /// Quadratic control point through the curve handle.
    fn control(&self) -> Option<P> {
        let c = self.curve?;
        let m = self.mid();
        Some((2.0 * c.0 - m.0, 2.0 * c.1 - m.1))
    }
    pub fn shift(&mut self, dx: f32, dy: f32) {
        let mv = |p: &mut P| *p = (p.0 + dx, p.1 + dy);
        self.pts.iter_mut().for_each(mv);
        self.tail.iter_mut().for_each(mv);
        self.curve.iter_mut().for_each(mv);
    }
    pub fn map(&mut self, f: impl Fn(P) -> P) {
        self.pts.iter_mut().for_each(|p| *p = f(*p));
        self.tail.iter_mut().for_each(|p| *p = f(*p));
        self.curve.iter_mut().for_each(|p| *p = f(*p));
    }
    pub fn tail_polygon(&self) -> Option<(P, P, P)> {
        let tip = self.tail?;
        let b = self.bounds();
        if self.tool == Tool::Step {
            let (c, r) = (self.pts[0], b.w / 2.0);
            let d = dist(c, tip);
            if d <= r {
                return None;
            }
            let (ux, uy) = ((tip.0 - c.0) / d, (tip.1 - c.1) / d);
            let (along, side) = (r * r / d, r * (d * d - r * r).sqrt() / d);
            let t = (c.0 + ux * along, c.1 + uy * along);
            return Some(((t.0 - uy * side, t.1 + ux * side), tip, (t.0 + uy * side, t.1 - ux * side)));
        }
        if b.has(tip) || b.w < 1.0 || b.h < 1.0 {
            return None;
        }
        let c = b.center();
        let d = dist(c, tip);
        let (ux, uy) = ((tip.0 - c.0) / d, (tip.1 - c.1) / d);
        let half = (0.3 * (b.w + b.h) / 2.0).min(b.w.min(b.h)) / 2.0;
        Some(((c.0 - uy * half, c.1 + ux * half), tip, (c.0 + uy * half, c.1 - ux * half)))
    }
    pub fn hit(&self, p: P, tol: f32) -> bool {
        let b = self.bounds();
        let q = rotate(p, b.center(), -self.rot);
        if let Some((a, t, c)) = self.tail_polygon() {
            if in_tri(q, a, t, c) {
                return true;
            }
        }
        let w = tol + self.style.width / 2.0;
        match self.tool {
            Tool::Step => dist(p, self.pts[0]) <= b.w / 2.0 + tol,
            t if t.freehand() => self.pts.len() == 1 && dist(q, self.pts[0]) <= w || self.pts.windows(2).any(|s| seg_dist(q, s[0], s[1]) <= w),
            t if t.curved() => {
                let (a, e) = (self.pts[0], self.pts[1]);
                match self.control() {
                    None => seg_dist(q, a, e) <= w,
                    Some(c) => {
                        let at = |t: f32| {
                            let u = 1.0 - t;
                            (u * u * a.0 + 2.0 * u * t * c.0 + t * t * e.0, u * u * a.1 + 2.0 * u * t * c.1 + t * t * e.1)
                        };
                        (0..24).any(|i| seg_dist(q, at(i as f32 / 24.0), at((i + 1) as f32 / 24.0)) <= w)
                    }
                }
            }
            Tool::Rect | Tool::Ellipse if self.style.fill[3] == 0.0 => {
                let (o, i) = (b.inset(-w), b.inset(w));
                if self.tool == Tool::Rect {
                    o.has(q) && !(i.w > 0.0 && i.h > 0.0 && i.has(q))
                } else {
                    let e = |r: RectF| r.w > 0.0 && r.h > 0.0 && ((q.0 - r.cx()) / (r.w / 2.0)).powi(2) + ((q.1 - r.cy()) / (r.h / 2.0)).powi(2) <= 1.0;
                    e(o) && !e(i)
                }
            }
            _ => b.inset(-tol).has(q),
        }
    }
}

/// Uploaded bitmaps that stay valid while their inputs do.
#[derive(Default)]
pub struct Cache {
    /// The pixel buffer stays alive with its bitmap, because its address is part of the key.
    map: RefCell<HashMap<u64, (Arc<Vec<u8>>, ID2D1Bitmap1)>>,
}
impl Cache {
    pub fn get(&self, key: u64, owner: &Image, make: impl FnOnce() -> Option<ID2D1Bitmap1>) -> Option<ID2D1Bitmap1> {
        if let Some(b) = self.map.borrow().get(&key) {
            return Some(b.1.clone());
        }
        let b = make()?;
        let mut m = self.map.borrow_mut();
        if m.len() > 96 {
            m.clear();
        }
        m.insert(key, (owner.px.clone(), b.clone()));
        Some(b)
    }
    /// Draw a picture of any height, as tiles.
    pub fn image(&self, c: &Canvas, img: &Image, dst: RectF, smooth: bool) {
        const T: i32 = 4096;
        let (sx, sy) = (dst.w / img.w as f32, dst.h / img.h as f32);
        for y in (0..img.h).step_by(T as usize) {
            for x in (0..img.w).step_by(T as usize) {
                let r = Rect::new(x, y, T, T).intersect(&img.rect());
                let key = crate::ui::id((Arc::as_ptr(&img.px) as usize, img.hdr.is_some(), c.hdr.map(f32::to_bits), x, y, "tile"));
                if let Some(b) = self.get(key, img, || c.gpu.upload(&img.crop(r), c.hdr).ok()) {
                    c.bitmap(&b, RectF::new(dst.x + x as f32 * sx, dst.y + y as f32 * sy, r.w as f32 * sx, r.h as f32 * sy), None, 1.0, smooth);
                }
            }
        }
    }
}

/// A region as premultiplied RGBA floats: scRGB when `hdr`, else 0..1 sRGB.
fn region(base: &Image, r: Rect, hdr: Option<f32>) -> Vec<[f32; 4]> {
    let c = base.crop(r);
    match hdr {
        None => c.px.par_chunks_exact(4).map(|p| [p[2] as f32 / 255.0, p[1] as f32 / 255.0, p[0] as f32 / 255.0, p[3] as f32 / 255.0]).collect(),
        Some(w) => {
            let data = c.hdr.clone().unwrap_or_else(|| Arc::new(to_scrgb(&c, w)));
            data.par_chunks_exact(4).map(|p| [p[0].to_f32(), p[1].to_f32(), p[2].to_f32(), p[3].to_f32()]).collect()
        }
    }
}
fn to_image(w: i32, h: i32, f: &[[f32; 4]], hdr: Option<f32>) -> Image {
    match hdr {
        None => Image::new(w, h, f.par_iter().flat_map_iter(|p| [p[2], p[1], p[0], p[3]].map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)).collect()),
        Some(white) => Image::from_hdr(w, h, f.par_iter().flat_map_iter(|p| p.map(f16::from_f32)).collect(), white),
    }
}
pub fn box_blur(f: &mut Vec<[f32; 4]>, w: usize, h: usize, radius: f32) {
    if w == 0 || h == 0 {
        return;
    }
    let r = (radius / 2.0).round().max(1.0) as usize;
    let pass = |src: &[[f32; 4]], w: usize, h: usize| -> Vec<[f32; 4]> {
        // Blur rows and transpose, so two passes cover both axes.
        let rows: Vec<Vec<[f32; 4]>> = src
            .par_chunks(w)
            .map(|row| {
                let at = |i: isize| row[i.clamp(0, w as isize - 1) as usize];
                let mut s = [0f32; 4];
                for i in -(r as isize)..=r as isize {
                    let p = at(i);
                    (0..4).for_each(|c| s[c] += p[c]);
                }
                let n = (2 * r + 1) as f32;
                (0..w as isize)
                    .map(|x| {
                        let o = s.map(|v| v / n);
                        let (a, b) = (at(x + r as isize + 1), at(x - r as isize));
                        (0..4).for_each(|c| s[c] += a[c] - b[c]);
                        o
                    })
                    .collect()
            })
            .collect();
        let mut out = vec![[0f32; 4]; w * h];
        out.par_chunks_mut(h).enumerate().for_each(|(x, col)| {
            for (y, o) in col.iter_mut().enumerate() {
                *o = rows[y][x];
            }
        });
        out
    };
    for _ in 0..3 {
        *f = pass(f, w, h);
        *f = pass(f, h, w);
    }
}

fn effect(base: &Image, a: &Ann, r: Rect, hdr: Option<f32>) -> Image {
    let (w, h) = (r.w as usize, r.h as usize);
    match a.tool {
        Tool::Mosaic => {
            // Average whole blocks and force alpha to 1: the redaction must not leak the source.
            let f = region(base, r, hdr);
            let block = a.style.amount.max(3.0) as usize;
            let (bw, bh) = (w.div_ceil(block), h.div_ceil(block));
            let dark = hdr.map_or(36.0 / 255.0, |w| srgb_to_linear(36.0 / 255.0) * w);
            let cells: Vec<[f32; 4]> = (0..bw * bh)
                .into_par_iter()
                .map(|i| {
                    let (cx, cy) = (i % bw * block, i / bw * block);
                    let (mut s, mut n) = ([0f32; 3], 0f32);
                    for y in cy..(cy + block).min(h) {
                        for p in &f[y * w + cx..y * w + (cx + block).min(w)] {
                            (0..3).for_each(|c| s[c] += p[c] + dark * (1.0 - p[3]));
                            n += 1.0;
                        }
                    }
                    [s[0] / n, s[1] / n, s[2] / n, 1.0]
                })
                .collect();
            let out: Vec<_> = (0..w * h).into_par_iter().map(|i| cells[i / w / block * bw + i % w / block]).collect();
            to_image(r.w, r.h, &out, hdr)
        }
        Tool::Blur => {
            // Read a margin around the area, so its edges blur with real neighbours.
            let m = a.style.amount.ceil() as i32 * 2;
            let wide = r.inflate(m).intersect(&base.rect());
            let mut f = region(base, wide, hdr);
            box_blur(&mut f, wide.w as usize, wide.h as usize, a.style.amount);
            to_image(wide.w, wide.h, &f, hdr).crop(r.offset(-wide.x, -wide.y))
        }
        Tool::Remove if a.style.text_only => hide_text(base, r, hdr),
        Tool::Remove => fill_from_edges(base, r, hdr),
        Tool::Marker => {
            let k = a.style.color;
            let k: [f32; 3] = std::array::from_fn(|i| if hdr.is_some() { srgb_to_linear(k[i]) } else { k[i] });
            let o = a.style.color[3];
            let f: Vec<_> = region(base, r, hdr).par_iter().map(|p| [0, 1, 2, 3].map(|i| if i == 3 { p[3] } else { p[i] * (1.0 - o + o * k[i]) })).collect();
            to_image(r.w, r.h, &f, hdr)
        }
        _ => base.crop(r),
    }
}

/// The middle value of each channel.
fn median(mut v: Vec<[f32; 4]>) -> [f32; 4] {
    let m = v.len() / 2;
    std::array::from_fn(|c| v.select_nth_unstable_by(m, |a, b| a[c].total_cmp(&b[c])).1[c])
}
/// Remove an object: every pixel is a mix of the pixels just outside the area, by distance.
fn fill_from_edges(base: &Image, r: Rect, hdr: Option<f32>) -> Image {
    let (w, h) = (r.w as usize, r.h as usize);
    let side = |s: Rect| -> Option<Vec<[f32; 4]>> {
        if s.intersect(&base.rect()) != s {
            return None;
        }
        let v = region(base, s, hdr);
        // The median along the side drops a line or a letter that touches the area.
        let n = (v.len() / 6).clamp(4, 24);
        Some((0..v.len()).into_par_iter().map(|i| median(v[i.saturating_sub(n)..(i + n + 1).min(v.len())].to_vec())).collect())
    };
    let mut sides = [Rect::new(r.x, r.y - 1, r.w, 1), Rect::new(r.x, r.b(), r.w, 1), Rect::new(r.x - 1, r.y, 1, r.h), Rect::new(r.r(), r.y, 1, r.h)].map(side);
    // When all the other sides have one colour, a side with a different colour touches another object. Its colour must not spread.
    let mids: Vec<(usize, [f32; 4])> = sides.iter().enumerate().filter_map(|(i, s)| Some((i, median(s.clone()?)))).collect();
    let alike = |a: &[f32; 4], b: &[f32; 4]| (0..4).all(|c| (a[c] - b[c]).abs() < 0.06);
    let odd = mids.iter().find(|(i, m)| {
        let rest: Vec<_> = mids.iter().filter(|o| o.0 != *i).map(|o| o.1).collect();
        rest.len() > 1 && rest.iter().all(|a| alike(a, &rest[0]) && !alike(a, m))
    });
    if let Some((i, _)) = odd {
        sides[*i] = None;
    }
    let [top, bottom, left, right] = sides;
    if [&top, &bottom, &left, &right].iter().all(|s| s.is_none()) {
        // The area is the full picture.
        return to_image(r.w, r.h, &vec![median(region(base, r, hdr)); w * h], hdr);
    }
    let out: Vec<_> = (0..w * h)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let (mut s, mut n) = ([0f32; 4], 0f32);
            for (line, at, d) in [(&top, x, y + 1), (&bottom, x, h - y), (&left, y, x + 1), (&right, y, w - x)] {
                if let Some(l) = line {
                    let k = 1.0 / (d * d) as f32;
                    (0..4).for_each(|c| s[c] += l[at][c] * k);
                    n += k;
                }
            }
            s.map(|v| v / n)
        })
        .collect();
    to_image(r.w, r.h, &out, hdr)
}
/// Paint over the pixels that differ from the background around them. Buttons, cards and pictures of one colour stay.
fn hide_text(base: &Image, r: Rect, hdr: Option<f32>) -> Image {
    const CELL: usize = 16;
    let wide = r.inflate(24).intersect(&base.rect());
    let f = region(base, wide, hdr);
    let (w, h) = (wide.w as usize, wide.h as usize);
    let (cw, ch) = (w.div_ceil(CELL), h.div_ceil(CELL));
    let around = (r.h as usize).clamp(48, 120) / 2;
    let cells: Vec<[f32; 4]> = (0..cw * ch)
        .into_par_iter()
        .map(|i| {
            let (cx, cy) = (i % cw * CELL + CELL / 2, i / cw * CELL + CELL / 2);
            let (x0, x1) = (cx.saturating_sub(around), (cx + around).min(w));
            // Every second pixel is enough for a median.
            median((cy.saturating_sub(around)..(cy + around).min(h)).step_by(2).flat_map(|y| (x0..x1).step_by(2).map(move |x| (x, y))).map(|(x, y)| f[y * w + x]).collect())
        })
        .collect();
    let level = |v: f32| if hdr.is_some() { v.max(0.0).sqrt() } else { v };
    let off = |a: &[f32; 4], b: &[f32; 4]| (0..4).map(|c| (level(a[c]) - level(b[c])).abs()).fold(0.0, f32::max);
    // A pixel is background when it is near the background of its cell or of a neighbour.
    let mut near: Vec<([f32; 4], bool)> = (0..w * h)
        .into_par_iter()
        .map(|i| {
            let (cx, cy) = (i % w / CELL, i / w / CELL);
            let best = (cy.saturating_sub(1)..(cy + 2).min(ch))
                .flat_map(|y| (cx.saturating_sub(1)..(cx + 2).min(cw)).map(move |x| y * cw + x))
                .map(|k| cells[k])
                .min_by(|a, b| off(a, &f[i]).total_cmp(&off(b, &f[i])))
                .unwrap();
            if off(&best, &f[i]) < 0.035 { (best, false) } else { (cells[cy * cw + cx], true) }
        })
        .collect();
    // The corner of a button has no cell of its own colour. Its background grows in from the pixels beside it.
    // Each step compares with the colour it started from, so it cannot walk into soft letter edges.
    let mut todo: Vec<usize> = (0..w * h).filter(|i| !near[*i].1).collect();
    while let Some(i) = todo.pop() {
        let own = near[i].0;
        for (ok, k) in [(i % w > 0, i.wrapping_sub(1)), (i % w + 1 < w, i + 1), (i >= w, i.wrapping_sub(w)), (i + w < w * h, i + w)] {
            if ok && near[k].1 && off(&own, &f[k]) < 0.035 {
                near[k] = (own, false);
                todo.push(k);
            }
        }
    }
    let (dx, dy) = ((r.x - wide.x) as usize, (r.y - wide.y) as usize);
    let out: Vec<_> = (0..r.w as usize * r.h as usize)
        .into_par_iter()
        .map(|i| {
            let (x, y) = (i % r.w as usize + dx, i / r.w as usize + dy);
            // Soft letter edges are almost background, so go two pixels further.
            let text = (y.saturating_sub(2)..(y + 3).min(h)).any(|v| (x.saturating_sub(2)..(x + 3).min(w)).any(|u| near[v * w + u].1));
            if text { near[y * w + x].0 } else { f[y * w + x] }
        })
        .collect();
    to_image(r.w, r.h, &out, hdr)
}
/// The two ends of the even area around `p`, up and down or left and right.
pub fn measure(base: &Image, p: P, vertical: bool) -> Option<(P, P)> {
    let (x, y) = (p.0.floor() as i32, p.1.floor() as i32);
    if x < 0 || y < 0 || x >= base.w || y >= base.h {
        return None;
    }
    let own = base.at(x, y);
    let same = |x: i32, y: i32| {
        let q = base.at(x, y);
        (0..4).all(|c| q[c].abs_diff(own[c]) <= 12)
    };
    let (at, size) = if vertical { (y, base.h) } else { (x, base.w) };
    let ok = |v: i32| if vertical { same(x, v) } else { same(v, y) };
    let from = (0..at).rev().take_while(|v| ok(*v)).last().unwrap_or(at) as f32;
    let to = (at + 1..size).take_while(|v| ok(*v)).last().unwrap_or(at) as f32 + 1.0;
    let m = if vertical { x } else { y } as f32 + 0.5;
    Some(if vertical { ((m, from), (m, to)) } else { ((from, m), (to, m)) })
}
fn ruler(c: &Canvas, a: &Ann) {
    let s = &a.style;
    let (p, q) = (a.pts[0], a.pts[1]);
    let d = dist(p, q);
    let u = if d > 0.0 { ((q.0 - p.0) / d, (q.1 - p.1) / d) } else { (1.0, 0.0) };
    let half = s.width / 2.0;
    // The line stays inside the measured distance.
    let (e, f) = ((p.0 + u.0 * half, p.1 + u.1 * half), (q.0 - u.0 * half, q.1 - u.1 * half));
    c.line(e, f, s.width, s.color);
    let bar = 4.0 + s.width * 1.5;
    for v in [e, f] {
        c.line((v.0 - u.1 * bar, v.1 + u.0 * bar), (v.0 + u.1 * bar, v.1 - u.0 * bar), s.width, s.color);
    }
    let font = Font { size: s.size, weight: 600, ..s.font() };
    let text = format!("{d:.0} px");
    let (tw, th) = c.gpu.measure(&text, &font);
    let (w, h) = (tw + s.size * 0.9, th + s.size * 0.3);
    let m = a.mid();
    // On the line when there is space, else next to it.
    let room = d > if u.0.abs() > u.1.abs() { w } else { h } + bar * 2.0;
    let side = if room { 0.0 } else { bar + 4.0 };
    let (x, y) = if u.0.abs() > u.1.abs() { (m.0 - w / 2.0, m.1 - if room { h / 2.0 } else { side + h }) } else { (m.0 + if room { -w / 2.0 } else { side }, m.1 - h / 2.0) };
    let r = RectF::new(x, y, w, h);
    c.rrect(r, h * 0.28, s.color);
    c.text(&text, r, &font, if luma(s.color) > 0.6 { rgb(0x1c1c1e) } else { rgb(0xffffff) }, Align::Center);
}

fn arrow(c: &Canvas, a: &Ann) {
    let s = &a.style;
    let (p, tip) = (a.pts[0], a.pts[1]);
    if dist(p, tip) < 0.5 {
        return;
    }
    let ctl = a.control();
    let unit = |from: P, to: P| {
        let d = dist(from, to).max(0.001);
        ((to.0 - from.0) / d, (to.1 - from.1) / d)
    };
    let end = unit(ctl.unwrap_or(p), tip);
    let start = unit(ctl.unwrap_or(tip), p);
    let length = dist(p, tip);
    let half = (s.width * [2.0, 3.0, 2.0, 1.75, 1.75][s.arrow.min(4) as usize] + 2.0).min(length / 3.0);
    let at = |t: P, u: P, back: f32, side: f32| (t.0 - u.0 * back - u.1 * side, t.1 - u.1 * back + u.0 * side);
    if s.arrow == 1 {
        // One tapered body, always straight.
        let (hl, wing, shaft) = (half * 2.1, half, half * 0.36);
        let u = unit(p, tip);
        let g = c.geometry(p, &[Seg::Line(at(tip, u, hl, shaft)), Seg::Line(at(tip, u, hl * 1.12, wing)), Seg::Line(tip), Seg::Line(at(tip, u, hl * 1.12, -wing)), Seg::Line(at(tip, u, hl, -shaft))], true);
        c.fill_geo(&g, s.color);
        c.stroke_geo(&g, (s.width * 0.4).min(4.0), 0, false, s.color);
        return;
    }
    let len = half * 3.0;
    let both = s.arrow == 2;
    let pull = if s.arrow == 4 { 0.0 } else { len * 0.66 };
    let (from, to) = (if both { at(p, start, pull, 0.0) } else { p }, at(tip, end, pull, 0.0));
    let shaft = match ctl {
        Some(q) => c.geometry(from, &[Seg::Quad(q, to)], false),
        None => c.geometry(from, &[Seg::Line(to)], false),
    };
    c.stroke_geo(&shaft, s.width, s.dash, false, s.color);
    let head = |t: P, u: P| {
        let (l, r) = (at(t, u, len, half), at(t, u, len, -half));
        match s.arrow {
            4 => c.stroke_geo(&c.geometry(l, &[Seg::Line(t), Seg::Line(r)], false), s.width, 0, false, s.color),
            3 => c.fill_geo(&c.geometry(l, &[Seg::Line(t), Seg::Line(r)], true), s.color),
            _ => {
                let g = c.geometry(l, &[Seg::Line(t), Seg::Line(r), Seg::Quad(at(t, u, half * 2.0, 0.0), l)], true);
                c.fill_geo(&g, s.color);
                c.stroke_geo(&g, (s.width * 0.35).min(3.0), 0, false, s.color);
            }
        }
    };
    head(tip, end);
    if both {
        head(p, start);
    }
}

fn with_tail(c: &Canvas, body: ID2D1Geometry, a: &Ann) -> ID2D1Geometry {
    let Some((x, t, y)) = a.tail_polygon() else { return body };
    let tail = c.geometry(x, &[Seg::Line(t), Seg::Line(y)], true);
    unsafe {
        let g = c.gpu.factory.CreatePathGeometry().expect("path");
        let s = g.Open().expect("sink");
        let _ = body.CombineWithGeometry(&tail, D2D1_COMBINE_MODE_UNION, None, 0.1, &s);
        let _ = s.Close();
        g.cast().unwrap()
    }
}
pub fn text_area(a: &Ann) -> RectF {
    let b = a.bounds();
    if a.tool == Tool::Balloon { b.inset(10.0 + a.style.width / 2.0) } else { b }
}
pub fn text_layout(a: &Ann, text: &str) -> IDWriteTextLayout {
    let r = text_area(a);
    let wrap = !a.auto;
    let l = gpu().layout(text, &a.style.font(), if wrap { r.w } else { r.w.max(1.0) }, r.h.max(1.0), a.style.align(), wrap);
    if a.tool == Tool::Balloon {
        unsafe {
            let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        }
    }
    l
}

/// Draw one annotation. `skip_text` hides the text while its editor draws it.
pub fn draw(c: &Canvas, base: &Image, a: &Ann, cache: &Cache, skip_text: bool) {
    let b = a.bounds();
    let s = &a.style;
    let turn = Matrix3x2::translation(-b.cx(), -b.cy()) * Matrix3x2::rotation(a.rot) * Matrix3x2::translation(b.cx(), b.cy());
    let body = |c: &Canvas| {
        if a.rot != 0.0 {
            c.with(turn, || body(c, base, a, cache, skip_text, b));
        } else {
            body(c, base, a, cache, skip_text, b);
        }
    };
    c.gain.set(if a.img.is_none() { s.gain } else { 1.0 });
    c.layer(s.opacity, None, || {
        if s.shadow { c.shadow(s.shadow_blur, s.shadow_offset, s.shadow_color, body) } else { body(c) }
    });
    c.gain.set(1.0);
}
fn body(c: &Canvas, base: &Image, a: &Ann, cache: &Cache, skip_text: bool, b: RectF) {
    let s = &a.style;
    let edge = |g: &ID2D1Geometry| {
        if s.width > 0.0 && s.color[3] > 0.0 {
            c.stroke_geo(g, s.width, s.dash, false, s.color);
        }
    };
    match a.tool {
        Tool::Rect | Tool::Ellipse => {
            let g = if a.tool == Tool::Ellipse { c.ellipse_geometry(b) } else { c.rrect_geometry(b, s.radius.min(b.w.min(b.h) / 2.0)) };
            if s.fill[3] > 0.0 {
                c.fill_geo(&g, s.fill);
            }
            edge(&g);
        }
        Tool::Line => {
            let g = match a.control() {
                Some(q) => c.geometry(a.pts[0], &[Seg::Quad(q, a.pts[1])], false),
                None => c.geometry(a.pts[0], &[Seg::Line(a.pts[1])], false),
            };
            c.stroke_geo(&g, s.width, s.dash, false, s.color);
        }
        Tool::Arrow => arrow(c, a),
        Tool::Ruler => ruler(c, a),
        Tool::Pen | Tool::Highlighter | Tool::Eraser => {
            let col = if a.tool == Tool::Highlighter { alpha(s.color, 0.33) } else { s.color };
            if a.pts.len() == 1 {
                return c.circle(a.pts[0], s.width / 2.0, col);
            }
            // Smooth the stroke through the midpoints of its samples.
            let mut segs = Vec::with_capacity(a.pts.len());
            for w in a.pts.windows(2).skip(1) {
                segs.push(Seg::Quad(w[0], ((w[0].0 + w[1].0) / 2.0, (w[0].1 + w[1].1) / 2.0)));
            }
            segs.push(Seg::Line(*a.pts.last().unwrap()));
            c.stroke_geo(&c.geometry(a.pts[0], &segs, false), s.width, if a.tool == Tool::Pen { s.dash } else { 0 }, a.tool == Tool::Highlighter, col);
        }
        Tool::Text | Tool::Balloon => {
            if a.tool == Tool::Balloon {
                let g = with_tail(c, c.rrect_geometry(b, s.radius.min(b.w.min(b.h) / 2.0)), a);
                c.fill_geo(&g, s.fill);
                edge(&g);
            }
            if !skip_text {
                let r = text_area(a);
                c.text_layout(&text_layout(a, &a.text), (r.x, r.y), s.text);
            }
        }
        Tool::Step => {
            let g = with_tail(c, c.ellipse_geometry(b), a);
            c.fill_geo(&g, s.fill);
            edge(&g);
            let f = Font { size: s.size * 0.6, weight: 700, ..s.font() };
            let ink = if s.text == rgb(0xffffff) && luma(s.fill) > 0.72 { rgb(0x1c1c1e) } else { s.text };
            let l = c.gpu.layout(&step_text(a.number, s.steps), &f, b.w, b.h, Align::Center, false);
            unsafe {
                let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }
            c.text_layout(&l, (b.x, b.y), ink);
        }
        Tool::Emoji => {
            let f = Font { family: "Segoe UI Emoji".into(), size: b.h.min(b.w) * 0.75, weight: 400, italic: false };
            let l = c.gpu.layout(&a.text, &f, b.w, b.h, Align::Center, false);
            unsafe {
                let _ = l.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
            }
            c.text_layout(&l, (b.x, b.y), rgb(0));
        }
        Tool::Image | Tool::Cursor | Tool::Clone => {
            if let Some(i) = &a.img {
                let r = s.radius.min(b.w.min(b.h) / 2.0);
                let g = c.rrect_geometry(b, r);
                c.layer(1.0, (r > 0.0).then_some(&g), || cache.image(c, &i.0, b, true));
                edge(&g);
            }
        }
        Tool::Blur | Tool::Mosaic | Tool::Marker | Tool::Remove => {
            let r = Rect::new(b.x.round() as i32, b.y.round() as i32, b.w.round() as i32, b.h.round() as i32).intersect(&base.rect());
            if r.empty() {
                return;
            }
            let key = crate::ui::id((Arc::as_ptr(&base.px) as usize, r.x, r.y, r.w, r.h, a.tool, s.text_only, s.amount.to_bits(), s.color.map(f32::to_bits), c.hdr.map(f32::to_bits)));
            if let Some(bmp) = cache.get(key, base, || c.gpu.upload(&effect(base, a, r, c.hdr), c.hdr).ok()) {
                let g = c.rrect_geometry(b, s.radius);
                c.layer(1.0, (s.radius > 0.0).then_some(&g), || c.bitmap(&bmp, r.into(), None, 1.0, false));
            }
        }
        Tool::Magnify => {
            let r = b.round_out().intersect(&base.rect());
            if r.empty() {
                return;
            }
            let z = s.amount.max(1.0);
            let src: RectF = r.into();
            let all = RectF::new(b.cx() - src.cx() * z, b.cy() - src.cy() * z, base.w as f32 * z, base.h as f32 * z);
            let g = if s.ellipse { c.ellipse_geometry(b) } else { c.rrect_geometry(b, s.radius) };
            c.layer(1.0, Some(&g), || c.clip(b, || cache.image(c, base, all, true)));
            edge(&g);
        }
        Tool::Spotlight | Tool::Select | Tool::Crop | Tool::CutOut => {}
    }
}
/// All spotlights share one shade, so overlapping ones do not get darker.
pub fn draw_spotlights(c: &Canvas, size: (i32, i32), anns: &[Ann]) {
    let spots: Vec<&Ann> = anns.iter().filter(|a| a.tool == Tool::Spotlight).collect();
    let Some(first) = spots.first() else { return };
    unsafe {
        let full = RectF::new(0.0, 0.0, size.0 as f32, size.1 as f32);
        let mut shade = c.rrect_geometry(full, 0.0);
        for a in &spots {
            let b = a.bounds();
            let hole = if a.style.ellipse { c.ellipse_geometry(b) } else { c.rrect_geometry(b, a.style.radius) };
            let g = c.gpu.factory.CreatePathGeometry().expect("path");
            let s = g.Open().expect("sink");
            let m = Matrix3x2::translation(-b.cx(), -b.cy()) * Matrix3x2::rotation(a.rot) * Matrix3x2::translation(b.cx(), b.cy());
            let _ = shade.CombineWithGeometry(&hole, D2D1_COMBINE_MODE_EXCLUDE, Some(&m), 0.1, &s);
            let _ = s.Close();
            shade = g.cast().unwrap();
        }
        c.fill_geo(&shade, [0.0, 0.0, 0.0, first.style.amount / 100.0]);
    }
}
pub fn draw_all(c: &Canvas, base: &Image, anns: &[Ann], cache: &Cache, editing: Option<u64>) {
    let mut spots = false;
    for a in anns {
        if a.tool == Tool::Spotlight {
            if !std::mem::replace(&mut spots, true) {
                draw_spotlights(c, (base.w, base.h), anns);
            }
        } else {
            draw(c, base, a, cache, editing == Some(a.id));
        }
    }
}
