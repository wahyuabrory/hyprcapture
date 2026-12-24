//! The edited picture: base pixels, annotations, and an optional backdrop frame.
use crate::ann::*;
use crate::gfx::*;
use crate::img::{Image, Rect};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use windows_numerics::Matrix3x2;

/// Background frame around the picture, as in the ShareX background panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Backdrop {
    pub on: bool,
    pub from: Color,
    pub to: Color,
    pub angle: f32,
    pub clear: bool,
    pub margin: f32,
    pub padding: f32,
    pub radius: f32,
    pub shadow: f32,
    /// Width to height; 0 follows the picture.
    pub ratio: f32,
    #[serde(skip)]
    pub picture: Option<Picture>,
}
impl PartialEq for Picture {
    fn eq(&self, o: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &o.0)
    }
}
impl Default for Backdrop {
    fn default() -> Self {
        Self { on: false, from: rgb(0x2f6bff), to: rgb(0x9ad0ff), angle: 45.0, clear: false, margin: 64.0, padding: 0.0, radius: 12.0, shadow: 24.0, ratio: 0.0, picture: None }
    }
}
pub const GRADIENTS: [(u32, u32); 12] = [
    (0x2f6bff, 0x9ad0ff),
    (0xff5a36, 0xffc24b),
    (0x16a34a, 0xb8f27c),
    (0xe5484d, 0xffa3a3),
    (0xffd43b, 0xfff3b0),
    (0x0f766e, 0x67e8d9),
    (0x1c1c1e, 0x52525b),
    (0xe4e4e7, 0xffffff),
    (0xec4899, 0xffc6de),
    (0x0369a1, 0x38bdf8),
    (0x7f1d1d, 0xf97316),
    (0x000000, 0x000000),
];
impl Backdrop {
    /// Total size, and where the picture sits in it.
    pub fn frame(&self, w: f32, h: f32) -> (f32, f32, RectF) {
        if !self.on {
            return (w, h, RectF::new(0.0, 0.0, w, h));
        }
        let e = self.margin + self.padding;
        let (mut tw, mut th) = (w + 2.0 * e, h + 2.0 * e);
        if self.ratio > 0.0 {
            if tw / th < self.ratio { tw = th * self.ratio } else { th = tw / self.ratio }
        }
        let (tw, th) = (tw.round(), th.round());
        (tw, th, RectF::new(((tw - w) / 2.0).round(), ((th - h) / 2.0).round(), w, h))
    }
    fn draw(&self, c: &Canvas, base: &Image, cache: &Cache, inside: impl Fn(&Canvas)) {
        let (w, h, at) = self.frame(base.w as f32, base.h as f32);
        let all = RectF::new(0.0, 0.0, w, h);
        if let Some(p) = &self.picture {
            let k = (w / p.0.w as f32).max(h / p.0.h as f32);
            let (pw, ph) = (p.0.w as f32 * k, p.0.h as f32 * k);
            c.clip(all, || cache.image(c, &p.0, RectF::new((w - pw) / 2.0, (h - ph) / 2.0, pw, ph), true));
        } else if !self.clear {
            let (s, k) = self.angle.to_radians().sin_cos();
            let l = (w * k.abs() + h * s.abs()) / 2.0;
            c.gradient(all, (w / 2.0 - k * l, h / 2.0 - s * l), (w / 2.0 + k * l, h / 2.0 + s * l), &[(0.0, self.from), (1.0, self.to)]);
        }
        let card = at.inset(-self.padding);
        // The padding continues the colour of the picture's corner.
        let p = base.at(0, 0);
        let edge = [p[2] as f32 / 255.0, p[1] as f32 / 255.0, p[0] as f32 / 255.0, 1.0];
        let content = |c: &Canvas| {
            if self.padding > 0.0 {
                c.rrect(card, self.radius, edge);
            }
            let r = (self.radius - self.padding).max(0.0);
            let g = c.rrect_geometry(at, r);
            c.layer(1.0, Some(&g), || c.with(Matrix3x2::translation(at.x, at.y), || inside(c)));
        };
        if self.shadow > 0.0 {
            c.shadow(self.shadow / 2.0, (0.0, self.shadow / 3.0), alpha(rgb(0), 0.45), content);
        } else {
            content(c);
        }
    }
}

#[derive(Clone)]
pub struct Doc {
    pub base: Image,
    /// Offset of the base's corner from the first picture's corner, so crops stay in place on screen.
    pub origin: (i32, i32),
    pub anns: Vec<Ann>,
    pub backdrop: Backdrop,
}
impl Doc {
    pub fn new(base: Image) -> Self {
        Self { base, origin: (0, 0), anns: vec![], backdrop: Backdrop::default() }
    }
    pub fn draw(&self, c: &Canvas, cache: &Cache, editing: Option<u64>) {
        let inside = |c: &Canvas| {
            // Whole steps stay sharp. Between them the nearest pixel makes uneven rows, so blend there.
            let k = c.transform().M11;
            let blend = k < 6.0 && (k - k.round()).abs() > 0.001;
            cache.image(c, &self.base, RectF::new(0.0, 0.0, self.base.w as f32, self.base.h as f32), blend);
            draw_all(c, &self.base, &self.anns, cache, editing);
        };
        if self.backdrop.on { self.backdrop.draw(c, &self.base, cache, inside) } else { inside(c) }
    }
    pub fn plain(&self) -> bool {
        self.anns.is_empty() && !self.backdrop.on
    }
    /// The final picture. HDR output needs an HDR base.
    pub fn render(&self, hdr: Option<f32>) -> Result<Image> {
        if self.plain() {
            return Ok(if hdr.is_some() { self.base.clone() } else { self.base.sdr() });
        }
        let hdr = if self.base.hdr.is_some() { hdr } else { None };
        let (w, h, _) = self.backdrop.frame(self.base.w as f32, self.base.h as f32);
        let cache = Cache::default();
        gpu().render(w as i32, h as i32, hdr, |c| self.draw(c, &cache, None))
    }
    pub fn crop(&mut self, r: Rect) {
        let r = r.intersect(&self.base.rect());
        if r.empty() {
            return;
        }
        self.base = self.base.crop(r);
        self.origin = (self.origin.0 + r.x, self.origin.1 + r.y);
        self.anns.iter_mut().for_each(|a| a.shift(-r.x as f32, -r.y as f32));
    }
    /// Remove a band and join the two sides.
    pub fn cut(&mut self, from: i32, to: i32, vertical: bool) {
        let b = &self.base;
        let size = if vertical { b.w } else { b.h };
        let (from, to) = (from.clamp(0, size), to.clamp(0, size));
        let n = to - from;
        if n <= 0 || n >= size {
            return;
        }
        let (nw, nh) = if vertical { (b.w - n, b.h) } else { (b.w, b.h - n) };
        let mut out = Image::blank(nw, nh);
        if b.hdr.is_some() {
            out.hdr = Some(std::sync::Arc::new(vec![half::f16::ZERO; nw as usize * nh as usize * 4]));
        }
        let (first, last, at) = if vertical {
            (Rect::new(0, 0, from, b.h), Rect::new(to, 0, b.w - to, b.h), (from, 0))
        } else {
            (Rect::new(0, 0, b.w, from), Rect::new(0, to, b.w, b.h - to), (0, from))
        };
        if !first.empty() {
            out.blit(&b.crop(first), 0, 0);
        }
        if !last.empty() {
            out.blit(&b.crop(last), at.0, at.1);
        }
        self.base = out;
        let pull = |v: f32| if v >= to as f32 { v - n as f32 } else { v.min(from as f32) };
        self.anns.iter_mut().for_each(|a| a.map(|p| if vertical { (pull(p.0), p.1) } else { (p.0, pull(p.1)) }));
    }
    /// Replace the base with a processed picture and scale annotations when the size changed.
    pub fn replace(&mut self, img: Image, map: impl Fn(P) -> P) {
        self.base = img;
        self.anns.iter_mut().for_each(|a| a.map(&map));
    }
    pub fn flatten(&mut self) -> Result<()> {
        let hdr = self.base.hdr.is_some().then_some(1.0);
        let b = self.backdrop.clone();
        self.base = self.render(hdr)?;
        self.anns.clear();
        self.backdrop = Backdrop { on: false, ..b };
        Ok(())
    }
}
