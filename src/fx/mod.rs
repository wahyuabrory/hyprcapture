//! Image effects. Each entry has a category, a name, a parameter line and a function.
//! The list and the parameters follow the ShareX image editor (GPL-3.0).
use crate::gfx::*;
use crate::img::Image;
use rayon::prelude::*;
mod adjust;
mod borders;
mod draw;
mod stylize;
mod transform;

pub type Px = [f32; 4];
/// Straight-alpha RGBA pixels, 0..255.
#[derive(Clone)]
pub struct Buf {
    pub w: i32,
    pub h: i32,
    pub p: Vec<Px>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    N(f32),
    C(Color),
    T(String),
}
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Slider(f32, f32, f32),
    Toggle,
    Choice(Vec<&'static str>),
    Color,
    Text,
    File,
}
#[derive(Clone, Debug)]
pub struct Param {
    pub name: &'static str,
    pub kind: Kind,
    pub def: Val,
}
/// Values in parameter order.
pub struct Args(pub Vec<Val>);
impl Args {
    pub fn n(&self, i: usize) -> f32 {
        if let Val::N(v) = self.0[i] { v } else { 0.0 }
    }
    /// A percentage as 0..1.
    pub fn k(&self, i: usize) -> f32 {
        self.n(i) / 100.0
    }
    pub fn i(&self, i: usize) -> i32 {
        self.n(i).round() as i32
    }
    pub fn b(&self, i: usize) -> bool {
        self.n(i) > 0.5
    }
    /// Colour as 0..255 pixels.
    pub fn c(&self, i: usize) -> Px {
        self.col(i).map(|v| v * 255.0)
    }
    pub fn col(&self, i: usize) -> Color {
        if let Val::C(v) = self.0[i] { v } else { [0.0; 4] }
    }
    pub fn t(&self, i: usize) -> &str {
        if let Val::T(v) = &self.0[i] { v } else { "" }
    }
}
type Run = fn(&Buf, &Args) -> Buf;
pub struct Fx {
    pub cat: &'static str,
    pub name: &'static str,
    spec: &'static str,
    run: Run,
}
pub const fn fx(cat: &'static str, name: &'static str, spec: &'static str, run: Run) -> Fx {
    Fx { cat, name, spec, run }
}
impl Fx {
    /// `Amount=-100..100:0; Invert?=1; Mode|A,B=0; Colour#=ff0000; Title$=text; Map@`
    pub fn params(&self) -> Vec<Param> {
        self.spec
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let (l, r) = s.split_once('=').unwrap_or((s, ""));
                if let Some(n) = l.strip_suffix('?') {
                    return Param { name: n, kind: Kind::Toggle, def: Val::N((r == "1") as i32 as f32) };
                }
                if let Some(n) = l.strip_suffix('#') {
                    return Param { name: n, kind: Kind::Color, def: Val::C(parse_color(r).unwrap_or(rgb(0))) };
                }
                if let Some(n) = l.strip_suffix('$') {
                    return Param { name: n, kind: Kind::Text, def: Val::T(r.into()) };
                }
                if let Some(n) = l.strip_suffix('@') {
                    return Param { name: n, kind: Kind::File, def: Val::T(String::new()) };
                }
                if let Some((n, c)) = l.split_once('|') {
                    return Param { name: n, kind: Kind::Choice(c.split(',').collect()), def: Val::N(r.parse().unwrap_or(0.0)) };
                }
                let (range, d) = r.split_once(':').unwrap_or((r, "0"));
                let (lo, hi) = range.split_once("..").unwrap_or(("0", "100"));
                let (lo, hi, d): (f32, f32, f32) = (lo.parse().unwrap_or(0.0), hi.parse().unwrap_or(100.0), d.parse().unwrap_or(0.0));
                let step = if hi - lo <= 2.0 { 0.01 } else if hi - lo <= 20.0 && r.contains(".") && [lo, hi, d].iter().any(|v| v.fract() != 0.0) { 0.1 } else { 1.0 };
                Param { name: l, kind: Kind::Slider(lo, hi, step), def: Val::N(d) }
            })
            .collect()
    }
    pub fn apply(&self, img: &Image, a: &Args) -> Image {
        let out = (self.run)(&Buf::of(img), a);
        Image::from_f32(out.w, out.h, &out.p)
    }
}
pub fn all() -> impl Iterator<Item = &'static Fx> {
    [adjust::LIST, transform::LIST, stylize::LIST, borders::LIST, draw::LIST].into_iter().flatten()
}
pub fn find(name: &str) -> Option<&'static Fx> {
    all().find(|f| f.name.eq_ignore_ascii_case(name))
}

/// 0 left, 1 right, 2 mirror, 3 upside down.
pub fn turn(img: &Image, how: usize) -> Image {
    let (w, h) = (img.w, img.h);
    let (nw, nh) = if how < 2 { (h, w) } else { (w, h) };
    let from = move |x: i32, y: i32| match how {
        0 => (w - 1 - y, x),
        1 => (y, h - 1 - x),
        2 => (w - 1 - x, y),
        _ => (x, h - 1 - y),
    };
    fn go<T: Copy + Send + Sync + Default>(src: &[T], w: i32, nw: i32, nh: i32, from: impl Fn(i32, i32) -> (i32, i32) + Sync) -> Vec<T> {
        let mut out = vec![T::default(); (nw * nh) as usize * 4];
        out.par_chunks_mut(nw as usize * 4).enumerate().for_each(|(y, row)| {
            for x in 0..nw {
                let (sx, sy) = from(x, y as i32);
                let s = (sy * w + sx) as usize * 4;
                row[x as usize * 4..][..4].copy_from_slice(&src[s..s + 4]);
            }
        });
        out
    }
    let mut out = Image::new(nw, nh, go(&img.px, w, nw, nh, from));
    out.hdr = img.hdr.as_ref().map(|f| std::sync::Arc::new(go(f, w, nw, nh, from)));
    out
}

// ---- pixel helpers ----
pub fn lum(p: Px) -> f32 {
    p[0] * 0.299 + p[1] * 0.587 + p[2] * 0.114
}
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}
/// Mix colour, keep the alpha of `a`.
pub fn mixp(a: Px, b: Px, t: f32) -> Px {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t), a[3]]
}
pub fn mix4(a: Px, b: Px, t: f32) -> Px {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t), lerp(a[3], b[3], t)]
}
pub fn mul(a: Px, k: f32) -> Px {
    [a[0] * k, a[1] * k, a[2] * k, a[3]]
}
pub fn add(a: Px, b: Px, k: f32) -> Px {
    [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k, a[3]]
}
pub fn screen(a: Px, b: Px, k: f32) -> Px {
    let f = |a: f32, b: f32| 255.0 - (255.0 - a) * (255.0 - (b * k).clamp(0.0, 255.0)) / 255.0;
    [f(a[0], b[0]), f(a[1], b[1]), f(a[2], b[2]), a[3]]
}
/// `top` over `under`.
pub fn over(top: Px, under: Px) -> Px {
    let (ta, ua) = (top[3] / 255.0, under[3] / 255.0);
    let a = ta + ua * (1.0 - ta);
    if a <= 0.0 {
        return [0.0; 4];
    }
    let f = |i: usize| (top[i] * ta + under[i] * ua * (1.0 - ta)) / a;
    [f(0), f(1), f(2), a * 255.0]
}
pub fn grey(v: f32) -> Px {
    [v, v, v, 255.0]
}
pub fn smooth(a: f32, b: f32, v: f32) -> f32 {
    let t = ((v - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
pub fn contrast(p: Px, k: f32) -> Px {
    let f = |v: f32| (v - 127.5) * k + 127.5;
    [f(p[0]), f(p[1]), f(p[2]), p[3]]
}
pub fn saturate(p: Px, k: f32) -> Px {
    let l = lum(p);
    [lerp(l, p[0], k), lerp(l, p[1], k), lerp(l, p[2], k), p[3]]
}
pub fn hsv(p: Px) -> [f32; 3] {
    crate::ui::rgb_hsv([p[0].clamp(0.0, 255.0) / 255.0, p[1].clamp(0.0, 255.0) / 255.0, p[2].clamp(0.0, 255.0) / 255.0, 1.0])
}
pub fn unhsv(h: f32, s: f32, v: f32, a: f32) -> Px {
    let c = crate::ui::hsv_rgb([h.rem_euclid(1.0), s.clamp(0.0, 1.0), v.clamp(0.0, 1.0)]);
    [c[0] * 255.0, c[1] * 255.0, c[2] * 255.0, a]
}
pub fn hash(x: i32, y: i32, seed: u32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x9E3779B1) ^ (y as u32).wrapping_mul(0x85EBCA77) ^ seed.wrapping_mul(0xC2B2AE3D);
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B3C6D);
    h = (h ^ (h >> 12)).wrapping_mul(0x297A2D39);
    (h ^ (h >> 15)) as f32 / u32::MAX as f32
}
/// Smooth value noise, 0..1.
pub fn noise(x: f32, y: f32, seed: u32) -> f32 {
    let (xi, yi) = (x.floor(), y.floor());
    let (fx, fy) = (x - xi, y - yi);
    let (fx, fy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let (xi, yi) = (xi as i32, yi as i32);
    lerp(lerp(hash(xi, yi, seed), hash(xi + 1, yi, seed), fx), lerp(hash(xi, yi + 1, seed), hash(xi + 1, yi + 1, seed), fx), fy)
}
pub fn fbm(mut x: f32, mut y: f32, oct: i32, gain: f32, seed: u32) -> f32 {
    let (mut s, mut a, mut n) = (0.0, 1.0, 0.0);
    for o in 0..oct {
        s += noise(x, y, seed + o as u32) * a;
        n += a;
        a *= gain;
        x *= 2.0;
        y *= 2.0;
    }
    s / n.max(1e-6)
}
pub struct Rng(pub u32);
impl Rng {
    pub fn f(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(1);
        hash(self.0 as i32, 77, 5)
    }
    pub fn r(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.f()
    }
}
/// Nearest jittered cell: (distance to the point, distance gap to the second, cell id, point).
pub fn cells(x: f32, y: f32, size: f32, jitter: f32, seed: u32) -> (f32, f32, (i32, i32), P) {
    let (cx, cy) = ((x / size).floor() as i32, (y / size).floor() as i32);
    let mut best = (f32::MAX, (0, 0), (0.0, 0.0));
    let mut second = f32::MAX;
    for j in cy - 1..=cy + 1 {
        for i in cx - 1..=cx + 1 {
            let px = (i as f32 + 0.5 + (hash(i, j, seed) - 0.5) * jitter) * size;
            let py = (j as f32 + 0.5 + (hash(i, j, seed + 9) - 0.5) * jitter) * size;
            let d = (px - x).hypot(py - y);
            if d < best.0 {
                second = best.0;
                best = (d, (i, j), (px, py));
            } else if d < second {
                second = d;
            }
        }
    }
    (best.0, second - best.0, best.1, best.2)
}

impl Buf {
    pub fn of(i: &Image) -> Self {
        Self { w: i.w, h: i.h, p: i.to_f32() }
    }
    pub fn image(&self) -> Image {
        Image::from_f32(self.w, self.h, &self.p)
    }
    pub fn new(w: i32, h: i32, f: impl Fn(i32, i32) -> Px + Sync) -> Self {
        let (w, h) = (w.max(1), h.max(1));
        let mut p = vec![[0.0; 4]; w as usize * h as usize];
        p.par_chunks_mut(w as usize).enumerate().for_each(|(y, r)| r.iter_mut().enumerate().for_each(|(x, o)| *o = f(x as i32, y as i32)));
        Self { w, h, p }
    }
    /// New pixels from the old ones, same size.
    pub fn map(&self, f: impl Fn(i32, i32, Px) -> Px + Sync) -> Self {
        Self::new(self.w, self.h, |x, y| f(x, y, self.p[(y * self.w + x) as usize]))
    }
    pub fn each(&self, f: impl Fn(Px) -> Px + Sync) -> Self {
        self.map(|_, _, p| f(p))
    }
    /// Pixel, with the coordinates clamped to the picture.
    pub fn at(&self, x: i32, y: i32) -> Px {
        self.p[(y.clamp(0, self.h - 1) * self.w + x.clamp(0, self.w - 1)) as usize]
    }
    /// Pixel, transparent outside.
    pub fn at0(&self, x: i32, y: i32) -> Px {
        if x < 0 || y < 0 || x >= self.w || y >= self.h { [0.0; 4] } else { self.p[(y * self.w + x) as usize] }
    }
    fn sample(&self, x: f32, y: f32, get: impl Fn(i32, i32) -> Px) -> Px {
        let (xi, yi) = (x.floor(), y.floor());
        let (fx, fy) = (x - xi, y - yi);
        let (xi, yi) = (xi as i32, yi as i32);
        let q = [get(xi, yi), get(xi + 1, yi), get(xi, yi + 1), get(xi + 1, yi + 1)];
        let k = [(1.0 - fx) * (1.0 - fy), fx * (1.0 - fy), (1.0 - fx) * fy, fx * fy];
        let a: f32 = (0..4).map(|i| q[i][3] * k[i]).sum();
        if a <= 0.0 {
            return [0.0; 4];
        }
        let f = |c: usize| (0..4).map(|i| q[i][c] * q[i][3] * k[i]).sum::<f32>() / a;
        [f(0), f(1), f(2), a]
    }
    pub fn get(&self, x: f32, y: f32) -> Px {
        self.sample(x, y, |x, y| self.at(x, y))
    }
    pub fn get0(&self, x: f32, y: f32) -> Px {
        self.sample(x, y, |x, y| self.at0(x, y))
    }
    /// Move pixels: `f` gives the source position of each output pixel.
    pub fn warp(&self, f: impl Fn(f32, f32) -> P + Sync) -> Self {
        self.map(|x, y, _| {
            let (sx, sy) = f(x as f32, y as f32);
            self.get(sx, sy)
        })
    }
    pub fn warp0(&self, w: i32, h: i32, f: impl Fn(f32, f32) -> P + Sync) -> Self {
        Self::new(w, h, |x, y| {
            let (sx, sy) = f(x as f32, y as f32);
            self.get0(sx, sy)
        })
    }
    pub fn size(&self) -> P {
        (self.w as f32, self.h as f32)
    }
    /// Gaussian look from three box passes, alpha-weighted.
    pub fn blur(&self, sigma: f32) -> Self {
        if sigma < 0.3 {
            return self.clone();
        }
        let mut p: Vec<Px> = self.p.par_iter().map(|p| [p[0] * p[3] / 255.0, p[1] * p[3] / 255.0, p[2] * p[3] / 255.0, p[3]]).collect();
        let r = ((sigma * sigma * 4.0 + 1.0).sqrt() / 2.0 - 0.5).max(0.5);
        for _ in 0..3 {
            p = box_pass(&p, self.w as usize, r);
            p = transpose(&p, self.w as usize);
            p = box_pass(&p, self.h as usize, r);
            p = transpose(&p, self.h as usize);
        }
        p.par_iter_mut().for_each(|p| {
            let k = if p[3] > 0.0 { 255.0 / p[3] } else { 0.0 };
            *p = [p[0] * k, p[1] * k, p[2] * k, p[3]];
        });
        Self { w: self.w, h: self.h, p }
    }
    pub fn luma(&self) -> Self {
        self.each(|p| [lum(p), lum(p), lum(p), 255.0])
    }
    /// Gradient (gx, gy, magnitude) of the brightness.
    pub fn sobel(&self) -> Self {
        let l = self.luma();
        l.map(|x, y, _| {
            let g = |dx: i32, dy: i32| l.at(x + dx, y + dy)[0];
            let gx = g(1, -1) + 2.0 * g(1, 0) + g(1, 1) - g(-1, -1) - 2.0 * g(-1, 0) - g(-1, 1);
            let gy = g(-1, 1) + 2.0 * g(0, 1) + g(1, 1) - g(-1, -1) - 2.0 * g(0, -1) - g(1, -1);
            [gx, gy, gx.hypot(gy), 255.0]
        })
    }
    /// Average colour per block of the size given.
    pub fn blocks(&self, s: i32) -> Self {
        let (bw, bh) = (self.w.div_ceil_(s), self.h.div_ceil_(s));
        Self::new(bw, bh, |bx, by| {
            let mut t = [0f32; 4];
            let mut n = 0.0;
            for y in by * s..((by + 1) * s).min(self.h) {
                for x in bx * s..((bx + 1) * s).min(self.w) {
                    let p = self.at(x, y);
                    (0..3).for_each(|i| t[i] += p[i] * p[3]);
                    t[3] += p[3];
                    n += 1.0;
                }
            }
            let a = t[3].max(1e-3);
            [t[0] / a, t[1] / a, t[2] / a, t[3] / n]
        })
    }
    pub fn conv(&self, k: [f32; 9], factor: f32, offset: f32) -> Self {
        self.map(|x, y, p| {
            let mut o = [offset, offset, offset, p[3]];
            for (i, k) in k.iter().enumerate().filter(|k| *k.1 != 0.0) {
                let q = self.at(x + i as i32 % 3 - 1, y + i as i32 / 3 - 1);
                (0..3).for_each(|c| o[c] += q[c] * k / factor);
            }
            o
        })
    }
    /// The picture on a larger transparent canvas.
    pub fn pad(&self, l: i32, t: i32, r: i32, b: i32) -> Self {
        Self::new(self.w + l + r, self.h + t + b, |x, y| self.at0(x - l, y - t))
    }
    /// Draw with Direct2D on top of a canvas of the size given.
    pub fn paint(w: i32, h: i32, f: impl FnOnce(&Canvas)) -> Self {
        match gpu().render(w, h, None, f) {
            Ok(i) => Self::of(&i),
            Err(e) => {
                crate::log(&format!("effect drawing failed: {e:#}"));
                Self::new(w, h, |_, _| [0.0; 4])
            }
        }
    }
    /// Draw on top of this picture.
    pub fn draw(&self, f: impl FnOnce(&Canvas)) -> Self {
        let top = Self::paint(self.w, self.h, f);
        self.map(|x, y, p| over(top.at(x, y), p))
    }
    pub fn below(&self, under: &Buf) -> Self {
        self.map(|x, y, p| over(p, under.at(x, y)))
    }
}
trait CeilDiv {
    fn div_ceil_(self, o: i32) -> i32;
}
impl CeilDiv for i32 {
    fn div_ceil_(self, o: i32) -> i32 {
        (self + o - 1) / o
    }
}
fn transpose(p: &[Px], w: usize) -> Vec<Px> {
    let h = p.len() / w;
    let mut o = vec![[0.0; 4]; p.len()];
    o.par_chunks_mut(h * 16).enumerate().for_each(|(b, rows)| {
        for (y0, cols) in (0..h).step_by(16).map(|y| (y, y..(y + 16).min(h))) {
            let _ = y0;
            for y in cols {
                for (i, row) in rows.chunks_mut(h).enumerate() {
                    row[y] = p[y * w + b * 16 + i];
                }
            }
        }
    });
    o
}
fn box_pass(p: &[Px], w: usize, r: f32) -> Vec<Px> {
    let n = r.floor() as i64;
    let frac = r - n as f32;
    let k = 1.0 / (2.0 * r + 1.0);
    let mut o = vec![[0.0; 4]; p.len()];
    o.par_chunks_mut(w).zip(p.par_chunks(w)).for_each(|(o, s)| {
        let at = |i: i64| s[i.clamp(0, w as i64 - 1) as usize];
        let mut sum = [0f32; 4];
        for i in -n..=n {
            let v = at(i);
            (0..4).for_each(|c| sum[c] += v[c]);
        }
        for x in 0..w as i64 {
            let (a, b) = (at(x - n - 1), at(x + n + 1));
            let out = at(x - n);
            for c in 0..4 {
                o[x as usize][c] = (sum[c] + (a[c] + b[c]) * frac) * k;
                sum[c] += b[c] - out[c];
            }
        }
    });
    o
}
