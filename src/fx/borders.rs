//! Frames around the picture. They make the picture larger, as in the ShareX editor.
use super::*;
use std::f32::consts::{PI, TAU};
const F: &str = "Border";

/// A point in the frame.
#[derive(Clone, Copy)]
struct At {
    x: f32,
    y: f32,
    /// Distance to the outer edge, and to the picture.
    out: f32,
    inn: f32,
    /// Position along the side.
    along: f32,
    /// 0 top, 1 right, 2 bottom, 3 left.
    side: i32,
    /// 0 at the outer edge, 1 at the picture.
    t: f32,
}
fn ring(s: &Buf, size: i32, f: impl Fn(At) -> Px + Sync) -> Buf {
    let (w, h) = (s.w + 2 * size, s.h + 2 * size);
    Buf::new(w, h, |x, y| {
        let p = s.at0(x - size, y - size);
        if p[3] >= 255.0 {
            return p;
        }
        let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
        let d = [fy, w as f32 - fx, h as f32 - fy, fx];
        let side = (0..4).min_by(|a, b| d[*a].total_cmp(&d[*b])).unwrap();
        let out = d[side];
        if out > size as f32 {
            return p;
        }
        let along = if side % 2 == 0 { fx } else { fy };
        over(p, f(At { x: fx, y: fy, out, inn: size as f32 - out, along, side: side as i32, t: out / size as f32 }))
    })
}
/// Light from the upper left: +1 lit side, -1 dark side.
fn lit(side: i32) -> f32 {
    if side == 0 || side == 3 { 1.0 } else { -1.0 }
}
fn bevel(p: Px, a: At, k: f32, w: f32) -> Px {
    let e = (1.0 - a.out / w).max(0.0) - (1.0 - a.inn / w).max(0.0);
    add(p, grey(1.0), e * lit(a.side) * k * 90.0)
}
fn stripe(d: f32, at: f32, w: f32) -> f32 {
    (w / 2.0 - (d - at).abs() + 0.5).clamp(0.0, 1.0)
}
fn solid(c: Px) -> Px {
    [c[0], c[1], c[2], 255.0]
}
fn seg_d(p: P, a: P, b: P) -> f32 {
    crate::ann::seg_dist(p, a, b)
}
/// Desktop-style window frame.
fn window(s: &Buf, title: &str, r: f32, dark: bool, shadow: f32, pad: f32, mac: bool) -> Buf {
    let k = (s.w as f32 / 1200.0).clamp(0.75, 2.0);
    let bar = (if mac { 38.0 } else { 34.0 } * k).round();
    let m = (shadow * 2.0).round();
    let (w, h) = (s.w as f32 + 2.0 * pad, s.h as f32 + bar + pad + if pad > 0.0 { 0.0 } else { 0.0 });
    let img = s.image();
    Buf::paint((w + 2.0 * m) as i32, (h + 2.0 * m) as i32, |c| {
        let body = RectF::new(m, m, w, h);
        let (bg, ink, line) = if dark { (rgb(0x202022), rgb(0xe4e4e7), rgb(0x3f3f46)) } else { (rgb(0xf4f4f5), rgb(0x3f3f46), rgb(0xd4d4d8)) };
        let content = |c: &Canvas| {
            c.rrect(body, r, bg);
            let g = c.rrect_geometry(body, r);
            c.layer(1.0, Some(&g), || c.image(&img, RectF::new(m + pad, m + bar, s.w as f32, s.h as f32), 1.0));
            c.frame(body.inset(0.5), r, 1.0, line);
        };
        if shadow > 0.0 { c.shadow(shadow / 2.0, (0.0, shadow / 3.0), alpha(rgb(0), 0.45), content) } else { content(c) }
        let head = RectF::new(m, m, w, bar);
        if mac {
            for (i, col) in [0xff5f57, 0xfebc2e, 0x28c840].into_iter().enumerate() {
                c.circle((m + (20.0 + i as f32 * 20.0) * k, head.cy()), 6.0 * k, rgb(col));
            }
            c.text(title, head, &Font { family: UI_FONT.into(), size: 13.0 * k, weight: 600, italic: false }, ink, Align::Center);
        } else {
            c.text(title, RectF::new(m + 14.0 * k, m, w - 160.0 * k, bar), &Font { family: "Segoe UI".into(), size: 12.5 * k, weight: 400, italic: false }, ink, Align::Left);
            for i in 0..3 {
                let p = (m + w - (23.0 + 46.0 * i as f32) * k, head.cy());
                let q = 5.0 * k;
                match i {
                    0 => {
                        c.line((p.0 - q, p.1 - q), (p.0 + q, p.1 + q), 1.0 * k, ink);
                        c.line((p.0 - q, p.1 + q), (p.0 + q, p.1 - q), 1.0 * k, ink);
                    }
                    1 => c.frame(RectF::new(p.0 - q, p.1 - q, 2.0 * q, 2.0 * q), 1.5, 1.0 * k, ink),
                    _ => c.line((p.0 - q, p.1), (p.0 + q, p.1), 1.0 * k, ink),
                }
            }
        }
    })
}
/// Paint a shape cast from the alpha channel. `grow` keeps the whole shadow visible.
fn cast(s: &Buf, blur: f32, dx: i32, dy: i32, c: Px, k: f32, grow: bool) -> Buf {
    let e = blur as i32 * 2;
    let (l, t, r, b) = if grow { ((e - dx).max(0), (e - dy).max(0), (e + dx).max(0), (e + dy).max(0)) } else { (0, 0, 0, 0) };
    let p = s.pad(l, t, r, b);
    let m = p.pad(e, e, e, e).each(|p| [c[0], c[1], c[2], p[3]]).blur(blur / 1.6);
    p.map(|x, y, q| {
        let v = m.at0(x - dx + e, y - dy + e)[3];
        over(q, [c[0], c[1], c[2], v * k * c[3] / 255.0])
    })
}
/// Distance to the nearest clear pixel or picture edge, up to `n`.
fn inside(s: &Buf, n: i32) -> Vec<f32> {
    let w = s.w as usize;
    let mut d: Vec<f32> = s.p.iter().map(|p| if p[3] < 128.0 { 0.0 } else { n as f32 + 1.0 }).collect();
    let at = |d: &[f32], x: i32, y: i32| if x < 0 || y < 0 || x >= s.w || y >= s.h { 0.0 } else { d[y as usize * w + x as usize] };
    let run = |d: &mut Vec<f32>, x: i32, y: i32, o: [(i32, i32, f32); 4]| {
        let v = o.iter().map(|(i, j, k)| at(d, x + i, y + j) + k).fold(at(d, x, y), f32::min);
        d[y as usize * w + x as usize] = v;
    };
    for y in 0..s.h {
        for x in 0..s.w {
            run(&mut d, x, y, [(-1, 0, 1.0), (0, -1, 1.0), (-1, -1, 1.414), (1, -1, 1.414)]);
        }
    }
    for y in (0..s.h).rev() {
        for x in (0..s.w).rev() {
            run(&mut d, x, y, [(1, 0, 1.0), (0, 1, 1.0), (1, 1, 1.414), (-1, 1, 1.414)]);
        }
    }
    d
}
fn torn(s: &Buf, a: &Args, f: impl Fn(f32, i32) -> f32 + Sync) -> Buf {
    s.map(|x, y, p| {
        let d = [y, s.w - 1 - x, s.h - 1 - y, x];
        let mut k = 1.0f32;
        for i in 0..4 {
            if a.b(2 + i as usize) {
                let along = if i % 2 == 0 { x } else { y } as f32;
                k = k.min((d[i as usize] as f32 - f(along, i) + 0.5).clamp(0.0, 1.0));
            }
        }
        [p[0], p[1], p[2], p[3] * k]
    })
}

pub const LIST: &[Fx] = &[
    fx(F, "Border", "Type|Outside,Inside=0; Size=1..100:5; Dash style|Solid,Dash,Dot,Dash-dot=0; Color#=000000", |s, a| {
        let n = a.n(1);
        let e = if a.i(0) == 0 { a.i(1) } else { 0 };
        s.pad(e, e, e, e).draw(|c| {
            let r = RectF::new(n / 2.0, n / 2.0, (s.w + 2 * e) as f32 - n, (s.h + 2 * e) as f32 - n);
            let g = c.rrect_geometry(r, 0.0);
            c.stroke_geo(&g, n, a.i(2) as u8, true, a.col(3));
        })
    }),
    fx(F, "Outline", "Size=1..50:3; Padding=0..100:0; Outline only?=0; Color#=000000", |s, a| {
        let (n, pad) = (a.i(0), a.i(1));
        let e = n + pad;
        let p = s.pad(e, e, e, e);
        // Grow the alpha shape by a disc.
        let grow = |r: i32| {
            let q = p.pad(1, 1, 1, 1).each(|p| grey(255.0 - p[3]));
            let q = Buf { p: q.p.iter().map(|p| [0.0, 0.0, 0.0, if p[0] < 128.0 { 0.0 } else { 255.0 }]).collect(), ..q };
            let d = inside(&q, r + 2);
            move |x: i32, y: i32| (r as f32 + 0.5 - d[((y + 1) * q.w + x + 1) as usize]).clamp(0.0, 1.0)
        };
        let (o, i) = (grow(e), grow(pad));
        let c = a.c(3);
        p.map(|x, y, q| {
            let k = (o(x, y) - if pad > 0 { i(x, y) } else { 0.0 }).max(0.0);
            let l = [c[0], c[1], c[2], c[3] * k];
            if a.b(2) { if q[3] > 128.0 { [0.0; 4] } else { l } } else { over(q, l) }
        })
    }),
    fx(F, "Shadow", "Opacity=0..100:80; Size=0..100:20; Offset X=-1000..1000:5; Offset Y=-1000..1000:5; Color#=000000; Auto resize?=1", |s, a| cast(s, a.n(1), a.i(2), a.i(3), a.c(4), a.k(0), a.b(5))),
    fx(F, "Glow", "Size=1..100:20; Strength=1..100:80; Offset X=-100..100:0; Offset Y=-100..100:0; Color#=ffffff; Auto resize?=1", |s, a| cast(s, a.n(0), a.i(2), a.i(3), a.c(4), a.k(1) * 1.3, a.b(5))),
    fx(F, "Inner shadow", "Opacity=0..100:70; Size=0..300:20; Color#=000000; Offset X=-300..300:0; Offset Y=-300..300:0", |s, a| {
        let e = a.i(1) + 2;
        let m = s.pad(e, e, e, e).blur(a.n(1) / 2.0);
        let c = a.c(2);
        s.map(|x, y, p| mixp(p, c, ((255.0 - m.at0(x + e - a.i(3), y + e - a.i(4))[3]) / 255.0 * 1.6).min(1.0) * a.k(0)))
    }),
    fx(F, "Edge feather", "Radius=0..100:12", |s, a| {
        s.map(|x, y, p| {
            let d = x.min(y).min(s.w - 1 - x).min(s.h - 1 - y) as f32 + 0.5;
            [p[0], p[1], p[2], p[3] * smooth(0.0, a.n(0).max(0.01), d)]
        })
    }),
    fx(F, "Bevel", "Size=1..40:10; Strength=0..100:70; Light angle=0..360:225; Highlight color#=ffffffd9; Shadow color#=000000b0", |s, a| {
        let d = inside(s, a.i(0));
        let (sn, cs) = a.n(2).to_radians().sin_cos();
        let at = |x: i32, y: i32| d[(y.clamp(0, s.h - 1) * s.w + x.clamp(0, s.w - 1)) as usize].min(a.n(0));
        s.map(|x, y, p| {
            let v = at(x, y);
            if v >= a.n(0) {
                return p;
            }
            let (gx, gy) = (at(x + 1, y) - at(x - 1, y), at(x, y + 1) - at(x, y - 1));
            let l = -(gx * cs + gy * sn) / 2.0 * -1.0;
            let c = if l < 0.0 { a.c(3) } else { a.c(4) };
            mixp(p, c, l.abs().min(1.0) * a.k(1) * (1.0 - v / a.n(0)).sqrt() * c[3] / 255.0)
        })
    }),
    fx(F, "Torn edge", "Depth=1..100:20; Range=1..100:20; Top?=1; Right?=1; Bottom?=1; Left?=1; Curved edges?=0", |s, a| {
        torn(s, a, |t, side| {
            let u = t / a.n(1);
            let (i, f) = (u.floor() as i32, u.fract());
            let f = if a.b(6) { f * f * (3.0 - 2.0 * f) } else { f };
            lerp(hash(i, side, 3), hash(i + 1, side, 3), f) * a.n(0)
        })
    }),
    fx(F, "Wave edge", "Depth=1..100:15; Range=1..100:20; Top?=1; Right?=1; Bottom?=1; Left?=1", |s, a| torn(s, a, |t, _| (1.0 - (t / a.n(1) * PI).sin().abs()) * a.n(0))),
    fx(F, "Reflection", "Percentage=1..100:20; Max alpha=0..255:255; Min alpha=0..255:0; Offset=0..100:0; Skew?=0; Skew size=1..100:25", |s, a| {
        let rh = ((s.h as f32 * a.k(0)) as i32).max(1);
        let sk = if a.b(4) { a.i(5) } else { 0 };
        let top = s.h + a.i(3);
        Buf::new(s.w + sk, top + rh, |x, y| {
            if y < top {
                return s.at0(x, y);
            }
            let t = (y - top) as f32 / rh as f32;
            let p = s.at0(x - (t * sk as f32) as i32, s.h - 1 - (y - top));
            [p[0], p[1], p[2], p[3] * lerp(a.n(1), a.n(2), t) / 255.0]
        })
    }),
    fx(F, "Windows 11 window", "Title$=; Corner radius=0..16:8; Dark mode?=0; Shadow size=0..60:16; Padding=0..100:0", |s, a| window(s, a.t(0), a.n(1), a.b(2), a.n(3), a.n(4), false)),
    fx(F, "macOS window", "Title$=; Corner radius=0..30:10; Dark mode?=0; Shadow size=0..60:20; Padding=0..100:0", |s, a| window(s, a.t(0), a.n(1), a.b(2), a.n(3), a.n(4), true)),
    fx(F, "Polaroid frame", "Border size=5..100:30; Bottom size=20..200:80; Rotation=-30..30:0; Frame color#=faf9f5; Caption$=; Shadow size=0..60:15", |s, a| {
        let (b, f) = (a.n(0), a.n(1));
        let (w, h) = (s.w as f32 + 2.0 * b, s.h as f32 + b + f);
        let (sn, cs) = a.n(2).to_radians().sin_cos();
        let m = a.n(5) * 2.0 + 2.0;
        let (nw, nh) = (w * cs.abs() + h * sn.abs() + 2.0 * m, w * sn.abs() + h * cs.abs() + 2.0 * m);
        let img = s.image();
        Buf::paint(nw as i32, nh as i32, |c| {
            c.shadow(a.n(5).max(0.1) / 2.0, (0.0, a.n(5) / 3.0), alpha(rgb(0), 0.4), |c| {
                c.with(windows_numerics::Matrix3x2::translation(-w / 2.0, -h / 2.0) * windows_numerics::Matrix3x2::rotation(a.n(2)) * windows_numerics::Matrix3x2::translation(nw / 2.0, nh / 2.0), || {
                    c.rrect(RectF::new(0.0, 0.0, w, h), 2.0, a.col(3));
                    c.image(&img, RectF::new(b, b, s.w as f32, s.h as f32), 1.0);
                    c.text(a.t(4), RectF::new(b, s.h as f32 + b, s.w as f32, f), &Font { family: UI_FONT.into(), size: (f * 0.34).min(40.0), weight: 500, italic: true }, rgb(0x3f3f46), Align::Center);
                })
            })
        })
    }),
    fx(F, "Film strip frame", "Border size=10..120:40; Hole size=20..80:55; Frame color#=0f0f0f; Side strips?=0; Scratches?=1", |s, a| {
        let n = a.n(0);
        let hole = n * a.k(1);
        let o = ring(s, a.i(0), |p| {
            let c = solid(a.c(2));
            if p.side % 2 == 1 && !a.b(3) {
                return c;
            }
            let u = p.along.rem_euclid(hole * 1.7) - hole * 0.85;
            let k = super::transform::corner(u + hole * 0.35, p.out - n / 2.0 + hole / 2.0, hole * 0.7, hole, hole * 0.15);
            if u.abs() < hole * 0.36 && (p.out - n / 2.0).abs() < hole * 0.51 { mixp(c, grey(238.0), k) } else { c }
        });
        if !a.b(4) {
            return o;
        }
        o.map(|x, y, p| if hash(x, 0, 6) > 0.997 && noise(x as f32, y as f32 * 0.02, 2) > 0.5 { screen(p, grey(150.0), 0.5) } else { p })
    }),
    fx(F, "Gradient fade border", "Border size=10..300:50; Outer color#=0a0a23; Mid color#=3c1478; Inner color#=b450c8; Mid-color position %=10..90:50; Inner glow edge?=1", |s, a| {
        ring(s, a.i(0), |p| {
            let m = a.k(4);
            let c = if p.t < m { mixp(a.c(1), a.c(2), p.t / m) } else { mixp(a.c(2), a.c(3), (p.t - m) / (1.0 - m)) };
            solid(if a.b(5) { add(c, grey(1.0), (1.0 - p.inn / 6.0).max(0.0) * 70.0) } else { c })
        })
    }),
    fx(F, "Rainbow border", "Border size=2..300:24; Saturation=0..100:100; Brightness=0..100:95; Hue offset=0..360:0; Glow=0..100:40; Inner line?=1", |s, a| {
        let (cx, cy) = (s.w as f32 / 2.0 + a.n(0), s.h as f32 / 2.0 + a.n(0));
        ring(s, a.i(0), |p| {
            let t = (p.y - cy).atan2(p.x - cx) / TAU + a.n(3) / 360.0;
            let c = add(unhsv(t, a.k(1), a.k(2), 255.0), grey(1.0), (p.t * PI).sin() * a.k(4) * 80.0);
            if a.b(5) && p.inn < 2.0 { grey(255.0) } else { c }
        })
    }),
    fx(F, "Crimson border", "Size=2..60:12; Color#=990012; Glow strength=0..100:50; Inner line?=1; Outer line?=1", |s, a| {
        ring(s, a.i(0), |p| {
            let c = add(a.c(1), a.c(1), (p.t * PI).sin() * a.k(2));
            let e = (a.b(3) && p.inn < 1.5) || (a.b(4) && p.out < 1.5);
            solid(if e { mul(a.c(1), 0.35) } else { c })
        })
    }),
    fx(F, "Golden border", "Size=5..80:25; Bevel strength=0..100:60; Color#=d4af37; Inner border?=1; Outer border?=1", |s, a| {
        ring(s, a.i(0), |p| {
            let sheen = ((p.x + p.y) * 0.018).sin() * 0.16 + (noise(p.along * 0.4, p.out * 0.05, 2) - 0.5) * 0.08;
            let c = bevel(mul(a.c(2), 1.0 + sheen), p, a.k(1) * 1.3, a.n(0) * 0.4);
            let e = (a.b(3) && p.inn < 2.0) || (a.b(4) && p.out < 2.0);
            solid(if e { mul(c, 0.55) } else { c })
        })
    }),
    fx(F, "Chrome metallic border", "Border size=4..300:36; Tint color#=c8cdd2; Reflectivity=0..100:80; Bevel strength=0..100:70; Inner line?=1; Outer line?=1", |s, a| {
        ring(s, a.i(0), |p| {
            let v = (p.t * PI * 1.0).sin() * 0.45 + (p.t * PI * 4.0 + p.along * 0.004).sin() * 0.25 * a.k(2);
            let c = bevel(mul(a.c(1), 0.72 + v), p, a.k(3), a.n(0) * 0.25);
            let e = (a.b(4) && p.inn < 1.5) || (a.b(5) && p.out < 1.5);
            solid(if e { mul(c, 0.35) } else { c })
        })
    }),
    fx(F, "Wooden frame", "Frame width=2..300:48; Grain strength=0..100:60; Bevel strength=0..100:65; Wood color#=8b5e3c", |s, a| {
        ring(s, a.i(0), |p| {
            let g = fbm(p.along * 0.008, p.out * 0.22 + noise(p.along * 0.01, p.side as f32, 5) * 3.0, 4, 0.6, 3 + p.side as u32);
            let c = mul(a.c(3), 1.0 + (g - 0.5) * a.k(1) * 1.5);
            // Mitred corners show a thin joint.
            let (w, h) = ((s.w + 2 * a.i(0)) as f32, (s.h + 2 * a.i(0)) as f32);
            let other = if p.side % 2 == 0 { p.x.min(w - p.x) } else { p.y.min(h - p.y) };
            solid(mul(bevel(c, p, a.k(2), a.n(0) * 0.22), if (other - p.out).abs() < 1.0 { 0.6 } else { 1.0 }))
        })
    }),
    fx(F, "Marble border", "Border size=2..300:50; Base color#=ebe6dc; Vein color#=5a5046; Vein strength=0..100:60; Vein scale=5..100:30; Inner bevel?=1", |s, a| {
        ring(s, a.i(0), |p| {
            let z = 1.0 / (a.n(4) * 3.0);
            let t = (fbm(p.x * z, p.y * z, 5, 0.55, 3) - 0.5).abs() * 2.0;
            let c = mixp(a.c(1), a.c(2), (1.0 - t * 5.0).max(0.0).powi(2) * a.k(3));
            let c = add(c, grey(1.0), (fbm(p.x * z * 3.0, p.y * z * 3.0, 3, 0.5, 8) - 0.5) * 24.0);
            solid(if a.b(5) { bevel(c, p, 0.5, 6.0) } else { c })
        })
    }),
    fx(F, "Brick wall border", "Border size=10..300:56; Brick color#=b25a3e; Mortar color#=c3bcaf; Mortar thickness=1..20:4; Color variation=0..100:40; Bevel strength=0..100:50", |s, a| {
        let bh = (a.n(0) / 3.0).clamp(8.0, 26.0);
        let bw = bh * 2.6;
        ring(s, a.i(0), |p| {
            let row = (p.y / bh).floor();
            let x = p.x + if row as i32 % 2 == 0 { 0.0 } else { bw / 2.0 };
            let (u, v) = (x.rem_euclid(bw), p.y.rem_euclid(bh));
            let d = u.min(bw - u).min(v).min(bh - v) - a.n(3) / 2.0;
            if d < 0.0 {
                return solid(mul(a.c(2), 0.92 + 0.12 * hash(p.x as i32, p.y as i32, 2)));
            }
            let k = 1.0 + (hash((x / bw).floor() as i32, row as i32, 3) - 0.5) * a.k(4) * 0.9 + (noise(p.x * 0.5, p.y * 0.5, 4) - 0.5) * 0.16;
            let e = (1.0 - d / 3.0).max(0.0) * a.k(5) * if u + v * 2.0 < bw / 2.0 + bh { 0.35 } else { -0.35 };
            solid(mul(a.c(1), k + e))
        })
    }),
    fx(F, "Mosaic tile border", "Border size=12..300:48; Tile size=4..60:14; Grout color#=d2cdc3; Grout width=0.5..8:2; Color variety=0..100:70; Saturation=0..100:85", |s, a| {
        let n = a.n(1);
        ring(s, a.i(0), |p| {
            let (i, j) = ((p.x / n).floor() as i32, (p.y / n).floor() as i32);
            let (u, v) = (p.x.rem_euclid(n), p.y.rem_euclid(n));
            if u.min(n - u).min(v).min(n - v) < a.n(3) / 2.0 {
                return solid(a.c(2));
            }
            unhsv(0.55 + (hash(i, j, 2) - 0.5) * a.k(4), a.k(5) * (0.6 + 0.4 * hash(i, j, 3)), 0.65 + 0.35 * hash(i, j, 4) - (u + v) / n * 0.08, 255.0)
        })
    }),
    fx(F, "Stained glass border", "Border size=20..300:60; Panel width=10..120:40; Lead thickness=1..12:3.5; Glass brightness=30..100:75; Glass glow?=1; Inner line?=1", |s, a| {
        ring(s, a.i(0), |p| {
            let (_, gap, id, _) = cells(p.x, p.y, a.n(1), 0.7, 5);
            if gap < a.n(2) || p.out < a.n(2) || (a.b(5) && p.inn < a.n(2)) {
                return grey(28.0);
            }
            let g = if a.b(4) { (gap / a.n(1)).min(0.4) } else { 0.0 };
            unhsv(hash(id.0, id.1, 1), 0.8 - g * 0.5, a.k(3) * (0.75 + g), 255.0)
        })
    }),
    fx(F, "Candy cane border", "Border width=1..200:10; Stripe width=2..60:12; Color A#=dc1414; Color B#=ffffff; Gloss=0..100:50; Rounded corners?=1", |s, a| {
        let o = ring(s, a.i(0), |p| {
            let t = (p.x + p.y).rem_euclid(a.n(1) * 2.0 * 1.414) / 1.414;
            let c = mixp(a.c(2), a.c(3), (t - a.n(1) + 0.5).clamp(0.0, 1.0));
            let c = add(c, grey(1.0), (1.0 - (p.t - 0.3).abs() * 5.0).max(0.0) * a.k(4) * 110.0);
            solid(mul(c, 1.0 - (p.t - 0.5).abs() * 0.35))
        });
        if !a.b(5) {
            return o;
        }
        let r = a.n(0) * 1.5;
        o.map(|x, y, p| [p[0], p[1], p[2], p[3] * super::transform::corner(x as f32 + 0.5, y as f32 + 0.5, o.w as f32, o.h as f32, r)])
    }),
    fx(F, "Rope border", "Border size=12..200:40; Rope color#=b4915a; Background color#=3c2d1e; Twist density=10..100:50; Fiber detail=0..100:55", |s, a| {
        ring(s, a.i(0), |p| {
            let v = (p.t - 0.5) * 2.0;
            if v.abs() > 0.8 {
                return solid(a.c(2));
            }
            let l = a.n(0) * lerp(2.2, 0.6, a.k(3));
            let u = ((p.along + v * a.n(0) * 0.4) / l).fract();
            let k = (u * PI).sin().sqrt() * (1.0 - (v / 0.8).powi(2) * 0.55);
            let f = (((p.along * 0.9 - v * a.n(0)) * 0.9).sin() * 0.5 + hash(p.x as i32, p.y as i32, 3) - 0.5) * a.k(4) * 0.22;
            solid(mul(a.c(1), 0.28 + k * 0.9 + f))
        })
    }),
    fx(F, "Celtic knot border", "Border size=16..200:52; Knot color#=b48c3c; Background color#=233719; Strand width=10..80:35; Outline strands?=1; Inner line?=1", |s, a| {
        let n = a.n(0);
        let w = a.k(3) * 0.62;
        ring(s, a.i(0), |p| {
            let u = p.along / n * PI;
            let v = (p.t - 0.5) * 2.0;
            let (l1, l2) = (u.sin() * 0.62, -u.sin() * 0.62);
            let (d1, d2) = ((v - l1).abs(), (v - l2).abs());
            // The upper strand changes at every crossing.
            let first = ((u / PI + 0.5).floor() as i32) % 2 == 0;
            let (a1, a2) = if first { (d1, d2) } else { (d2, d1) };
            let d = if a1 < w * 0.75 { a1 } else { a2 };
            let bg = if a.b(5) && (p.inn < 2.0 || p.out < 2.0) { a.c(1) } else { a.c(2) };
            if d > w * 0.75 || (d > w * 0.55 && !a.b(4)) {
                return solid(bg);
            }
            solid(if d > w * 0.5 && a.b(4) { mul(a.c(1), 0.3) } else { mul(a.c(1), 1.18 - d / w * 0.9) })
        })
    }),
    fx(F, "Chain link border", "Border size=16..250:52; Wire color#=aaafb4; Background color#=232830; Cell size=8..60:20; Wire width=1..8:2.5; Wire highlight?=1", |s, a| {
        let n = a.n(3) * 1.414;
        ring(s, a.i(0), |p| {
            let (u, v) = ((p.x + p.y).rem_euclid(n) - n / 2.0, (p.x - p.y).rem_euclid(n) - n / 2.0);
            let d = u.abs().min(v.abs()) / 1.414;
            let k = (a.n(4) / 2.0 - d + 0.5).clamp(0.0, 1.0);
            let hi = if a.b(5) { (1.0 - d / a.n(4) * 2.0).max(0.0) * 60.0 } else { 0.0 };
            solid(mixp(a.c(2), add(a.c(1), grey(1.0), hi), k))
        })
    }),
    fx(F, "Zigzag border", "Border size=8..200:36; Teeth height=5..80:40; Teeth width=4..80:24; Frame color#=282832; Accent color#=dcb43c; Accent stripe?=1", |s, a| {
        ring(s, a.i(0), |p| {
            let z = (p.along.rem_euclid(a.n(2)) / a.n(2) * 2.0 - 1.0).abs();
            let e = a.k(1) * z;
            if p.t < e {
                return [0.0; 4];
            }
            solid(if a.b(5) && p.t - e > 0.18 && p.t - e < 0.34 { a.c(4) } else { a.c(3) })
        })
    }),
    fx(F, "Art deco border", "Border size=20..300:64; Background color#=0f0f19; Accent color#=d4af37; Fan spacing=30..200:80; Fan rays=3..12:7; Inner stepped lines?=1", |s, a| {
        let n = a.n(0);
        ring(s, a.i(0), |p| {
            let mut k = stripe(p.out, 3.0, 2.0);
            if a.b(5) {
                k = k.max(stripe(p.inn, 3.0, 2.0)).max(stripe(p.inn, 8.0, 1.2));
            }
            let u = p.along.rem_euclid(a.n(3)) - a.n(3) / 2.0;
            let v = n - 10.0 - p.out;
            let d = u.hypot(v);
            let r = (a.n(3) * 0.48).min(n * 0.72);
            if v > 0.0 && d < r {
                let t = v.atan2(u) / PI * a.n(4);
                k = k.max(((1.3 - (t - t.round()).abs() * PI / a.n(4) * d) + 0.2).clamp(0.0, 1.0));
                k = k.max(stripe(d, r - 1.5, 2.0)).max(stripe(d, r * 0.35, 1.5));
            }
            solid(mixp(a.c(1), a.c(2), k))
        })
    }),
    fx(F, "Ornate scroll border", "Border size=10..200:48; Frame color#=f5f0dc; Ornament color#=a0823c; Line thickness=0.5..6:2; Fill background?=1; Shadow?=1", |s, a| {
        let n = a.n(0);
        ring(s, a.i(0), |p| {
            let l = n * 1.5;
            let u = p.along.rem_euclid(l) - l / 2.0;
            let flip = if (p.along / l).floor() as i32 % 2 == 0 { 1.0 } else { -1.0 };
            let v = (p.out - n / 2.0) * flip;
            // A spiral, joined by a wave.
            let (dx, dy) = (u, v + n * 0.08);
            let r = dx.hypot(dy);
            let t = dy.atan2(dx) / TAU;
            let gap = n * 0.13;
            let sp = ((r / gap - t).rem_euclid(1.0) - 0.5).abs() * gap;
            let mut d = if r < n * 0.3 { gap / 2.0 - sp } else { 9.0 };
            d = d.min((v - (u / l * TAU).cos() * -n * 0.3).abs());
            let k = (a.n(3) / 2.0 - d + 0.5).clamp(0.0, 1.0).max(stripe(p.out, 3.0, a.n(3))).max(stripe(p.inn, 3.0, a.n(3)));
            let mut bg = if a.b(4) { solid(a.c(1)) } else { [0.0; 4] };
            if a.b(5) && a.b(4) {
                bg = mul(bg, 1.0 - (a.n(3) * 1.5 - d).clamp(0.0, 1.0) * 0.18);
            }
            over([a.c(2)[0], a.c(2)[1], a.c(2)[2], 255.0 * k], bg)
        })
    }),
    fx(F, "Neon glow border", "Border size=10..200:50; Neon color#=00ffc8; Glow intensity=10..100:75; Tube width=1..20:4; Background color#=0a0a12; Double tube?=0", |s, a| {
        let n = a.n(0);
        ring(s, a.i(0), |p| {
            let d = if a.b(5) { (p.out - n * 0.35).abs().min((p.out - n * 0.65).abs()) } else { (p.out - n / 2.0).abs() };
            let halo = (-d / (n * 0.16)).exp() * a.k(2);
            let c = screen(a.c(4), a.c(1), halo * 1.1);
            solid(mixp(c, mixp(a.c(1), grey(255.0), 0.75), (a.n(3) / 2.0 - d + 0.5).clamp(0.0, 1.0)))
        })
    }),
    fx(F, "Circuit board border", "Border size=20..300:64; Board color#=0c3a20; Trace color#=b87333; Trace density=10..100:55; Trace glow?=1; Inner line?=1", |s, a| {
        let n = 12.0;
        ring(s, a.i(0), |p| {
            let (i, j) = ((p.x / n).floor() as i32, (p.y / n).floor() as i32);
            let mut d = f32::MAX;
            let mut pad = f32::MAX;
            for y in j - 1..=j + 1 {
                for x in i - 1..=i + 1 {
                    if hash(x, y, 2) > a.k(3) {
                        continue;
                    }
                    let c = ((x as f32 + 0.5) * n, (y as f32 + 0.5) * n);
                    let e = [(1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (1.0, -1.0)][(hash(x, y, 3) * 3.99) as usize];
                    d = d.min(seg_d((p.x, p.y), c, (c.0 + e.0 * n, c.1 + e.1 * n)));
                    if hash(x, y, 4) > 0.72 {
                        pad = pad.min((p.x - c.0).hypot(p.y - c.1));
                    }
                }
            }
            let mut k = (1.4 - d).clamp(0.0, 1.0).max((3.8 - pad).clamp(0.0, 1.0));
            if pad < 1.6 {
                k = 0.0;
            }
            if a.b(5) {
                k = k.max(stripe(p.inn, 2.0, 1.5));
            }
            let mut c = mul(a.c(1), 0.94 + 0.1 * noise(p.x * 0.3, p.y * 0.3, 3));
            if a.b(4) {
                c = screen(c, a.c(2), (1.0 - d / 6.0).max(0.0) * 0.3);
            }
            solid(mixp(c, a.c(2), k))
        })
    }),
    fx(F, "Frost ice border", "Border size=10..300:55; Ice color#=c8e1ff; Crystallization=0..100:65; Transparency=0..80:25; Ice sparkle?=1", |s, a| {
        ring(s, a.i(0), |p| {
            let (_, gap, id, _) = cells(p.x, p.y, lerp(40.0, 10.0, a.k(2)), 1.0, 7);
            let f = fbm(p.x * 0.05, p.y * 0.05, 4, 0.6, 3);
            let mut c = add(mul(a.c(1), 0.78 + f * 0.35), grey(1.0), (1.0 - gap / 2.0).max(0.0) * 60.0 + (hash(id.0, id.1, 4) - 0.5) * 26.0);
            if a.b(4) && hash(p.x as i32, p.y as i32, 8) > 0.996 {
                c = grey(255.0);
            }
            [c[0], c[1], c[2], 255.0 * (1.0 - a.k(3)) * smooth(0.0, 0.25, p.t + f * 0.3)]
        })
    }),
    fx(F, "Lava molten border", "Border size=12..300:56; Rock color#=1e1916; Lava color#=ff500a; Crack density=10..100:60; Glow intensity=10..100:70; Ember sparks?=1", |s, a| {
        ring(s, a.i(0), |p| {
            let w = (noise(p.x * 0.06, p.y * 0.06, 2) - 0.5) * 9.0;
            let (_, gap, id, _) = cells(p.x + w, p.y + w, lerp(60.0, 16.0, a.k(3)), 0.95, 6);
            let rock = mul(a.c(1), 0.7 + 0.7 * fbm(p.x * 0.12, p.y * 0.12, 3, 0.5, 4) + hash(id.0, id.1, 2) * 0.3);
            let c = screen(rock, a.c(2), (-gap / 5.0).exp() * a.k(4));
            let c = mixp(c, [255.0, 226.0, 120.0, 0.0], (1.0 - gap / 1.8).max(0.0));
            solid(if a.b(5) && hash(p.x as i32 / 2, p.y as i32 / 2, 9) > 0.997 { [255.0, 190.0, 80.0, 0.0] } else { c })
        })
    }),
    fx(F, "Starfield border", "Border size=12..300:60; Background color#=050512; Nebula tint#=280a50; Star density=10..100:65; Nebula intensity=0..100:45; Bright star glow?=1", |s, a| {
        ring(s, a.i(0), |p| {
            let mut c = screen(a.c(1), mul(a.c(2), 2.4), smooth(0.35, 0.8, fbm(p.x * 0.012, p.y * 0.012, 5, 0.55, 3)) * a.k(4) * 1.4);
            for (cell, seed) in [(7.0, 2), (26.0, 12)] {
                let (i, j) = ((p.x / cell).floor() as i32, (p.y / cell).floor() as i32);
                if hash(i, j, seed) < a.k(3) * 0.4 {
                    let q = ((i as f32 + 0.2 + 0.6 * hash(i, j, seed + 1)) * cell, (j as f32 + 0.2 + 0.6 * hash(i, j, seed + 2)) * cell);
                    let d = (p.x - q.0).hypot(p.y - q.1);
                    let r = if cell > 10.0 { 1.6 } else { 0.8 };
                    c = screen(c, [235.0, 240.0, 255.0, 0.0], (r - d + 0.6).clamp(0.0, 1.0) * (0.4 + 0.6 * hash(i, j, seed + 3)));
                    if a.b(5) && cell > 10.0 {
                        c = screen(c, [150.0, 180.0, 255.0, 0.0], (-d / 3.0).exp() * 0.6);
                    }
                }
            }
            solid(c)
        })
    }),
    fx(F, "Watercolor border", "Border size=10..300:60; Wash color#=b9a082; Edge roughness=0..100:65; Bleed amount=0..100:40; Opacity=10..100:90", |s, a| {
        ring(s, a.i(0), |p| {
            let e = fbm(p.x * 0.03, p.y * 0.03, 5, 0.6, 3);
            let t = p.t + (e - 0.5) * a.k(2);
            let k = smooth(0.06, 0.14, t);
            let rim = (1.0 - (t - 0.14).abs() * 14.0).max(0.0) * 0.35;
            let c = mul(a.c(1), 1.12 - rim - (fbm(p.x * 0.015, p.y * 0.015, 4, 0.5, 8) - 0.5) * (0.3 + a.k(3)));
            [c[0], c[1], c[2], 255.0 * k * a.k(4)]
        })
    }),
    fx(F, "Minecraft grass", "Block size=4..64:16; Grass rows=1..8:2; Dirt rows=1..16:4; Top edge?=0; Overlap=0..8:1; Grass color#=59b030; Dirt color#=866043", |s, a| {
        let n = a.i(0);
        let px = (n / 8).max(1);
        let rows = a.i(1) + a.i(2);
        let ov = (a.i(4) * px).min(n);
        let h = rows * n - ov;
        let top = a.b(3);
        let o = if top { s.pad(0, h, 0, 0) } else { s.pad(0, 0, 0, h) };
        o.map(|x, y, p| {
            let v = if top { y } else { y - s.h + ov };
            if v < 0 || v >= rows * n {
                return p;
            }
            let (i, j) = (x / px, v / px);
            let edge = a.i(1) * n / px + (hash(i, 0, 3) * 3.0) as i32 - 1;
            let hang = (hash(i, 1, 3) * 2.0) as i32;
            if j < hang && !top && ov > 0 {
                return p;
            }
            let k = 0.78 + 0.4 * hash(i, j, 5);
            solid(mul(if j < edge { a.c(5) } else { a.c(6) }, k))
        })
    }),
];
