//! Drawings on top of or behind the picture.
use super::*;
use std::f32::consts::{PI, TAU};
use std::path::Path;
use windows_numerics::Matrix3x2;
const D: &str = "Drawing";
fn at(place: i32, s: &Buf, w: f32, h: f32, dx: f32, dy: f32) -> P {
    let (c, r) = ((place % 3) as f32, (place / 3) as f32);
    ((s.w as f32 - w) * c / 2.0 + if c == 2.0 { -dx } else { dx }, (s.h as f32 - h) * r / 2.0 + if r == 2.0 { -dy } else { dy })
}
fn load(p: &str) -> Option<Image> {
    if p.is_empty() {
        return None;
    }
    Image::load(Path::new(p)).map_err(|e| crate::log(&format!("effect image: {e:#}"))).ok()
}
/// Put the drawing over the picture, or behind it.
fn put(s: &Buf, behind: bool, f: impl FnOnce(&Canvas)) -> Buf {
    if behind { s.below(&Buf::paint(s.w, s.h, f)) } else { s.draw(f) }
}
fn font(a: &Args, i: usize) -> Font {
    Font { family: a.t(i).into(), size: a.n(i + 1), weight: if a.b(i + 2) { 700 } else { 400 }, italic: a.b(i + 3) }
}
fn dim(v: f32, full: i32) -> f32 {
    if v < 0.0 { full as f32 } else { v }
}
pub const LIST: &[Fx] = &[
    fx(D, "Background", "Color#=000000", |s, a| s.each(|p| over(p, a.c(0)))),
    fx(D, "Background image", "Image file@; Center?=1; Tile?=0", |s, a| {
        let Some(i) = load(a.t(0)).map(|i| Buf::of(&i)) else { return s.clone() };
        s.map(|x, y, p| {
            let q = if a.b(2) {
                i.at(x % i.w, y % i.h)
            } else {
                let k = (s.w as f32 / i.w as f32).max(s.h as f32 / i.h as f32);
                let (ox, oy) = if a.b(1) { ((s.w as f32 - i.w as f32 * k) / 2.0, (s.h as f32 - i.h as f32 * k) / 2.0) } else { (0.0, 0.0) };
                i.get((x as f32 - ox) / k, (y as f32 - oy) / k)
            };
            over(p, q)
        })
    }),
    fx(D, "Checkerboard", "Size=1..100:10; Color#=d3d3d3; Color 2#=ffffff", |s, a| s.map(|x, y, p| over(p, a.c(1 + ((x / a.i(0) + y / a.i(0)) % 2) as usize)))),
    fx(D, "Gradient overlay", "Start color#=ff0080; End color#=0080ff; Angle=0..360:0; Opacity=0..100:50", |s, a| {
        let (sn, cs) = a.n(2).to_radians().sin_cos();
        let (w, h) = s.size();
        let l = (w * cs.abs() + h * sn.abs()).max(1.0);
        s.map(|x, y, p| {
            let t = ((x as f32 - w / 2.0) * cs + (y as f32 - h / 2.0) * sn) / l + 0.5;
            let c = mix4(a.c(0), a.c(1), t.clamp(0.0, 1.0));
            mixp(p, c, a.k(3) * c[3] / 255.0)
        })
    }),
    fx(D, "Line", "Start X=-10000..10000:0; Start Y=-10000..10000:0; End X=-10000..10000:200; End Y=-10000..10000:0; Color#=ffffff; Thickness=0.5..100:4", |s, a| {
        s.draw(|c| c.line((a.n(0), a.n(1)), (a.n(2), a.n(3)), a.n(5), a.col(4)))
    }),
    fx(D, "Shape", "Shape|Rectangle,Ellipse,Triangle,Diamond,Star,Heart=0; Placement|Top left,Top center,Top right,Middle left,Center,Middle right,Bottom left,Bottom center,Bottom right=0; Offset X=-10000..10000:0; Offset Y=-10000..10000:0; Width=-1..10000:100; Height=-1..10000:100; Color#=ffffff", |s, a| {
        let (w, h) = (dim(a.n(4), s.w), dim(a.n(5), s.h));
        let (x, y) = at(a.i(1), s, w, h, a.n(2), a.n(3));
        let p = |u: f32, v: f32| (x + u * w, y + v * h);
        s.draw(|c| match a.i(0) {
            0 => c.fill(RectF::new(x, y, w, h), a.col(6)),
            1 => c.fill_geo(&c.ellipse_geometry(RectF::new(x, y, w, h)), a.col(6)),
            2 => c.fill_geo(&c.geometry(p(0.5, 0.0), &[Seg::Line(p(1.0, 1.0)), Seg::Line(p(0.0, 1.0))], true), a.col(6)),
            3 => c.fill_geo(&c.geometry(p(0.5, 0.0), &[Seg::Line(p(1.0, 0.5)), Seg::Line(p(0.5, 1.0)), Seg::Line(p(0.0, 0.5))], true), a.col(6)),
            4 => {
                let v: Vec<P> = (0..10)
                    .map(|i| {
                        let (sn, cs) = (i as f32 * PI / 5.0 - PI / 2.0).sin_cos();
                        let r = if i % 2 == 0 { 0.5 } else { 0.2 };
                        p(0.5 + cs * r, 0.5 + sn * r)
                    })
                    .collect();
                let segs: Vec<Seg> = v[1..].iter().map(|q| Seg::Line(*q)).collect();
                c.fill_geo(&c.geometry(v[0], &segs, true), a.col(6));
            }
            _ => c.fill_geo(&c.geometry(p(0.5, 1.0), &[Seg::Cubic(p(-0.35, 0.45), p(0.12, -0.28), p(0.5, 0.22)), Seg::Cubic(p(0.88, -0.28), p(1.35, 0.45), p(0.5, 1.0))], true), a.col(6)),
        })
    }),
    fx(D, "Image", "Image file@; Placement|Top left,Top center,Top right,Middle left,Center,Middle right,Bottom left,Bottom center,Bottom right=0; Offset X=-10000..10000:0; Offset Y=-10000..10000:0; Size mode|Original,Fixed size,Percent of image,Percent of canvas=0; Width=-1..10000:0; Height=-1..10000:0; Rotate / flip|None,Rotate 90,Rotate 180,Rotate 270,Flip X,Flip Y=0; Tile?=0; Auto hide?=0; Opacity=0..100:100", |s, a| {
        let Some(mut i) = load(a.t(0)) else { return s.clone() };
        for h in [&[][..], &[1], &[2, 3], &[0], &[2], &[3]][a.i(7).clamp(0, 5) as usize] {
            i = turn(&i, *h);
        }
        let (iw, ih) = (i.w as f32, i.h as f32);
        let (w, h) = match a.i(4) {
            1 => (a.n(5), a.n(6)),
            2 => (iw * a.k(5), ih * a.k(6)),
            3 => (s.w as f32 * a.k(5), s.h as f32 * a.k(6)),
            _ => (iw, ih),
        };
        let (w, h) = match (w > 0.0, h > 0.0) {
            (true, true) => (w, h),
            (true, _) => (w, w * ih / iw),
            (_, true) => (h * iw / ih, h),
            _ => (iw, ih),
        };
        if a.b(9) && (w > s.w as f32 || h > s.h as f32) {
            return s.clone();
        }
        let (x, y) = at(a.i(1), s, w, h, a.n(2), a.n(3));
        s.draw(|c| {
            let Ok(b) = c.gpu.upload(&i, None) else { return };
            if a.b(8) {
                let (mut v, w, h) = (0.0, w.max(1.0), h.max(1.0));
                while v < s.h as f32 {
                    let mut u = 0.0;
                    while u < s.w as f32 {
                        c.bitmap(&b, RectF::new(u, v, w, h), None, a.k(10), true);
                        u += w;
                    }
                    v += h;
                }
            } else {
                c.bitmap(&b, RectF::new(x, y, w, h), None, a.k(10), true);
            }
        })
    }),
    fx(D, "Text", "Text$=Text; Placement|Top left,Top center,Top right,Middle left,Center,Middle right,Bottom left,Bottom center,Bottom right=0; Offset X=-10000..10000:0; Offset Y=-10000..10000:0; Angle=-360..360:0; Auto hide?=0; Font family$=Allo; Font size=1..500:36; Bold?=0; Italic?=0; Color#=ebebeb; Outline?=0; Outline size=1..100:5; Outline color#=eb0000; Shadow?=0; Shadow offset X=-1000..1000:0; Shadow offset Y=-1000..1000:5; Shadow color#=0000007d", |s, a| {
        let f = font(a, 6);
        let t = a.t(0);
        let (w, h) = gpu().measure(t, &f);
        if a.b(5) && (w > s.w as f32 || h > s.h as f32) {
            return s.clone();
        }
        let (x, y) = at(a.i(1), s, w, h, a.n(2), a.n(3));
        s.draw(|c| {
            let m = Matrix3x2::translation(-w / 2.0, -h / 2.0) * Matrix3x2::rotation(a.n(4)) * Matrix3x2::translation(x + w / 2.0, y + h / 2.0);
            c.with(m, || {
                let l = c.gpu.layout(t, &f, 100000.0, h, Align::Left, false);
                if a.b(14) {
                    c.text_layout(&l, (a.n(15), a.n(16)), a.col(17));
                }
                if a.b(11) {
                    let n = (a.n(12) * 4.0).clamp(12.0, 48.0);
                    for i in 0..n as i32 {
                        let (sn, cs) = (i as f32 / n * TAU).sin_cos();
                        c.text_layout(&l, (cs * a.n(12), sn * a.n(12)), a.col(13));
                    }
                }
                c.text_layout(&l, (0.0, 0.0), a.col(10));
            })
        })
    }),
    fx(D, "Text watermark", "Text$=Text watermark; Placement|Top left,Top center,Top right,Middle left,Center,Middle right,Bottom left,Bottom center,Bottom right=8; Offset X=-10000..10000:5; Offset Y=-10000..10000:5; Auto hide?=0; Font family$=Allo; Font size=1..500:15; Bold?=0; Italic?=0; Text color#=ebebeb; Draw text shadow?=0; Text shadow color#=000000; Text shadow offset X=-1000..1000:-1; Text shadow offset Y=-1000..1000:-1; Corner radius=0..100:4; Padding left=0..100:5; Padding top=0..100:5; Padding right=0..100:5; Padding bottom=0..100:5; Draw border?=1; Border color#=000000; Border size=0..50:1; Draw background?=1; Background color#=2a2f38", |s, a| {
        let f = font(a, 5);
        let t = a.t(0);
        let (tw, th) = gpu().measure(t, &f);
        let (w, h) = (tw + a.n(15) + a.n(17), th + a.n(16) + a.n(18));
        if a.b(4) && (w > s.w as f32 || h > s.h as f32) {
            return s.clone();
        }
        let (x, y) = at(a.i(1), s, w, h, a.n(2), a.n(3));
        let r = RectF::new(x.round(), y.round(), w.ceil(), h.ceil());
        s.draw(|c| {
            if a.b(22) {
                c.rrect(r, a.n(14), a.col(23));
            }
            if a.b(19) && a.n(21) > 0.0 {
                c.frame(r.inset(a.n(21) / 2.0), a.n(14), a.n(21), a.col(20));
            }
            let l = c.gpu.layout(t, &f, 100000.0, th, Align::Left, false);
            let p = (r.x + a.n(15), r.y + a.n(16));
            if a.b(10) {
                c.text_layout(&l, (p.0 + a.n(12), p.1 + a.n(13)), a.col(11));
            }
            c.text_layout(&l, p, a.col(9));
        })
    }),
    fx(D, "Confetti", "Count=10..1000:150; Min size=2..40:4; Max size=4..80:12; Opacity=0..100:90; Background?=0", |s, a| {
        put(s, a.b(4), |c| {
            let mut r = Rng(31);
            let cols = [0xff5252, 0xffd43b, 0x30d158, 0x2f6bff, 0xec4899, 0xff9f1c, 0x22c1c3];
            for i in 0..a.i(0) {
                let n = r.r(a.n(1), a.n(2).max(a.n(1)));
                let p = (r.f() * s.w as f32, r.f() * s.h as f32);
                let col = alpha(rgb(cols[(r.f() * 6.99) as usize]), a.k(3));
                let m = Matrix3x2::rotation(r.f() * 360.0) * Matrix3x2::translation(p.0, p.1);
                c.with(m, || if i % 4 == 0 { c.circle((0.0, 0.0), n / 2.0, col) } else { c.fill(RectF::new(-n / 2.0, -n / 5.0, n, n * 0.4), col) });
            }
        })
    }),
    fx(D, "Snowflakes", "Count=10..500:80; Min size=2..20:3; Max size=4..60:14; Opacity=0..100:85; Random angle?=1; Background?=0", |s, a| {
        put(s, a.b(5), |c| {
            let mut r = Rng(41);
            for _ in 0..a.i(0) {
                let n = r.r(a.n(1), a.n(2).max(a.n(1)));
                let p = (r.f() * s.w as f32, r.f() * s.h as f32);
                let turn = if a.b(4) { r.f() * 60.0 } else { 0.0 };
                let col = alpha(rgb(0xffffff), a.k(3) * r.r(0.6, 1.0));
                if n < 6.0 {
                    c.circle(p, n / 2.0, col);
                    continue;
                }
                for arm in 0..6 {
                    c.with(Matrix3x2::rotation(turn + arm as f32 * 60.0) * Matrix3x2::translation(p.0, p.1), || {
                        let w = (n / 14.0).max(0.8);
                        c.line((0.0, 0.0), (n / 2.0, 0.0), w, col);
                        c.line((n * 0.28, 0.0), (n * 0.4, n * 0.12), w, col);
                        c.line((n * 0.28, 0.0), (n * 0.4, -n * 0.12), w, col);
                    });
                }
            }
        })
    }),
    fx(D, "Particles", "Image file@; Count=1..1000:20; Background?=0; Random size?=0; Size min=1..10000:64; Size max=1..10000:128; Random angle?=0; Angle min=0..360:0; Angle max=0..360:360; Random opacity?=0; Opacity min=0..100:0; Opacity max=0..100:100; No overlap?=0; Overlap offset=0..1000:0; Edge overlap?=0", |s, a| {
        // A folder of images becomes the particle set, as in ShareX.
        let p = Path::new(a.t(0));
        let dir = if p.is_dir() { Some(p) } else { None };
        let imgs: Vec<Image> = match dir {
            Some(d) => std::fs::read_dir(d).into_iter().flatten().flatten().filter_map(|e| Image::load(&e.path()).ok()).take(64).collect(),
            None => load(a.t(0)).into_iter().collect(),
        };
        if imgs.is_empty() {
            return s.clone();
        }
        put(s, a.b(2), |c| {
            let bmps: Vec<_> = imgs.iter().filter_map(|i| c.gpu.upload(i, None).ok()).collect();
            if bmps.len() != imgs.len() {
                return;
            }
            let mut r = Rng(51);
            let mut used: Vec<RectF> = vec![];
            for _ in 0..a.i(1) {
                let k = (r.f() * (imgs.len() as f32 - 0.001)) as usize;
                let (iw, ih) = (imgs[k].w as f32, imgs[k].h as f32);
                let n = if a.b(3) { r.r(a.n(4), a.n(5).max(a.n(4))) } else { iw.max(ih) };
                let (w, h) = (n * iw / iw.max(ih), n * ih / iw.max(ih));
                let mut place = None;
                for _ in 0..if a.b(12) { 200 } else { 1 } {
                    let q = if a.b(14) { RectF::new(r.r(-w, s.w as f32), r.r(-h, s.h as f32), w, h) } else { RectF::new(r.r(0.0, (s.w as f32 - w).max(0.0)), r.r(0.0, (s.h as f32 - h).max(0.0)), w, h) };
                    let o = q.inset(-a.n(13));
                    if !a.b(12) || used.iter().all(|u| o.x >= u.r() || u.x >= o.r() || o.y >= u.b() || u.y >= o.b()) {
                        place = Some(q);
                        break;
                    }
                }
                let Some(q) = place else { break };
                used.push(q);
                let t = if a.b(6) { r.r(a.n(7), a.n(8)) } else { 0.0 };
                let o = if a.b(9) { r.r(a.k(10), a.k(11)) } else { 1.0 };
                c.with(Matrix3x2::rotation(t) * Matrix3x2::translation(q.cx(), q.cy()), || c.bitmap(&bmps[k], RectF::new(-w / 2.0, -h / 2.0, w, h), None, o, true));
            }
        })
    }),
    fx(D, "Fake cursor", "Count=1..200:1; Scale=0.5..5:1; Random size?=0; Random size min=0.5..5:0.5; Random size max=0.5..5:2; Random angle?=0; Random angle min=0..360:0; Random angle max=0..360:360; Fill color#=ffffff; Border color#=000000", |s, a| {
        s.draw(|c| {
            let mut r = Rng(61 + s.w as u32);
            for _ in 0..a.i(0) {
                let k = if a.b(2) { r.r(a.n(3), a.n(4)) } else { a.n(1) };
                let t = if a.b(5) { r.r(a.n(6), a.n(7)) } else { 0.0 };
                let p = (r.r(0.1, 0.9) * s.w as f32, r.r(0.1, 0.9) * s.h as f32);
                c.with(Matrix3x2::scale(k, k) * Matrix3x2::rotation(t) * Matrix3x2::translation(p.0, p.1), || {
                    let pts = [(0.0, 17.0), (4.0, 13.2), (6.6, 19.2), (9.2, 18.1), (6.7, 12.2), (12.0, 12.0)];
                    let segs: Vec<Seg> = pts.iter().map(|p| Seg::Line(*p)).collect();
                    let g = c.geometry((0.0, 0.0), &segs, true);
                    c.fill_geo(&g, a.col(8));
                    c.stroke_geo(&g, 1.0, 0, false, a.col(9));
                });
            }
        })
    }),
];
