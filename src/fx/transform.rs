//! Geometry: size, rotation, and warps.
use super::*;
const T: &str = "Transform";
const D: &str = "Distort";
fn center(s: &Buf, a: &Args, i: usize) -> P {
    (a.k(i) * s.w as f32, a.k(i + 1) * s.h as f32)
}
fn how(s: &Buf, h: usize) -> Buf {
    Buf::of(&turn(&s.image(), h))
}
/// Map output to input through a 3x3 matrix given as source corners.
fn quad(s: &Buf, q: [P; 4], w: i32, h: i32) -> Buf {
    let Some(m) = homography([(0.0, 0.0), (s.w as f32, 0.0), (s.w as f32, s.h as f32), (0.0, s.h as f32)], q).and_then(invert) else { return s.clone() };
    s.warp0(w, h, |x, y| {
        let (x, y) = (x + 0.5, y + 0.5);
        let k = m[6] * x + m[7] * y + m[8];
        if k <= 1e-6 {
            return (-9.0, -9.0);
        }
        ((m[0] * x + m[1] * y + m[2]) / k - 0.5, (m[3] * x + m[4] * y + m[5]) / k - 0.5)
    })
}
fn homography(a: [P; 4], b: [P; 4]) -> Option<[f32; 9]> {
    let mut m = [[0f64; 9]; 8];
    for i in 0..4 {
        let (x, y, u, v) = (a[i].0 as f64, a[i].1 as f64, b[i].0 as f64, b[i].1 as f64);
        m[i * 2] = [x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y, u];
        m[i * 2 + 1] = [0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y, v];
    }
    for i in 0..8 {
        let p = (i..8).max_by(|p, q| m[*p][i].abs().total_cmp(&m[*q][i].abs()))?;
        m.swap(i, p);
        if m[i][i].abs() < 1e-9 {
            return None;
        }
        let row = m[i];
        for (j, r) in m.iter_mut().enumerate().filter(|r| r.0 != i) {
            let _ = j;
            let k = r[i] / row[i];
            (0..9).for_each(|c| r[c] -= k * row[c]);
        }
    }
    let mut o = [1f32; 9];
    (0..8).for_each(|i| o[i] = (m[i][8] / m[i][i]) as f32);
    Some(o)
}
fn invert(m: [f32; 9]) -> Option<[f32; 9]> {
    let m = m.map(|v| v as f64);
    let c = |a: usize, b: usize, c: usize, d: usize| m[a] * m[d] - m[b] * m[c];
    let det = m[0] * c(4, 5, 7, 8) - m[1] * c(3, 5, 6, 8) + m[2] * c(3, 4, 6, 7);
    if det.abs() < 1e-12 {
        return None;
    }
    let o = [c(4, 5, 7, 8), c(2, 1, 8, 7), c(1, 2, 4, 5), c(5, 3, 8, 6), c(0, 2, 6, 8), c(2, 0, 5, 3), c(3, 4, 6, 7), c(1, 0, 7, 6), c(0, 1, 3, 4)];
    Some(o.map(|v| (v / det) as f32))
}
/// Corners after a 3D rotation, seen from a camera in front of the picture.
fn turn3d(w: f32, h: f32, r: [f32; 3], depth: f32) -> [P; 4] {
    let [rx, ry, rz] = r.map(f32::to_radians);
    let cam = w.max(h) * 2.0;
    [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, y)| {
        let (x, y, z) = (x * w, y * h, depth);
        let (x, y) = (x * rz.cos() - y * rz.sin(), x * rz.sin() + y * rz.cos());
        let (y, z) = (y * rx.cos() - z * rx.sin(), y * rx.sin() + z * rx.cos());
        let (x, z) = (x * ry.cos() + z * ry.sin(), -x * ry.sin() + z * ry.cos());
        let k = cam / (cam + z);
        (x * k, y * k)
    })
}
fn place(q: &[P], s: &Buf, auto: bool) -> (P, i32, i32) {
    if !auto {
        return ((s.w as f32 / 2.0, s.h as f32 / 2.0), s.w, s.h);
    }
    let f = |g: fn(&P) -> f32| (q.iter().map(g).fold(f32::MAX, f32::min), q.iter().map(g).fold(f32::MIN, f32::max));
    let ((x0, x1), (y0, y1)) = (f(|p| p.0), f(|p| p.1));
    ((-x0, -y0), (x1 - x0).ceil().max(1.0) as i32, (y1 - y0).ceil().max(1.0) as i32)
}
fn rotated(s: &Buf, r: [f32; 3], auto: bool) -> Buf {
    let q = turn3d(s.w as f32, s.h as f32, r, 0.0);
    let (o, w, h) = place(&q, s, auto);
    quad(s, q.map(|p| (p.0 + o.0, p.1 + o.1)), w, h)
}
fn radial(s: &Buf, c: P, rad: f32, f: impl Fn(f32) -> (f32, f32) + Sync) -> Buf {
    // `f` takes 0..1 inside the radius and gives (new radius factor, turn).
    s.warp(|x, y| {
        let (dx, dy) = (x - c.0, y - c.1);
        let d = dx.hypot(dy);
        if d >= rad || d < 1e-3 {
            return (x, y);
        }
        let (k, t) = f(d / rad);
        let (sn, cs) = t.sin_cos();
        (c.0 + (dx * cs - dy * sn) * k, c.1 + (dx * sn + dy * cs) * k)
    })
}
fn half(s: &Buf) -> f32 {
    s.w.min(s.h) as f32 / 2.0
}
pub const LIST: &[Fx] = &[
    fx(T, "Rotate", "Angle=-360..360:0; Auto resize?=1", |s, a| {
        let (sn, cs) = a.n(0).to_radians().sin_cos();
        let (w, h) = s.size();
        let q = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, y)| (x * w * cs - y * h * sn, x * w * sn + y * h * cs));
        let (o, nw, nh) = place(&q, s, a.b(1));
        quad(s, q.map(|p| (p.0 + o.0, p.1 + o.1)), nw, nh)
    }),
    fx(T, "Rotate 90° clockwise", "", |s, _| how(s, 1)),
    fx(T, "Rotate 90° counter clockwise", "", |s, _| how(s, 0)),
    fx(T, "Rotate 180°", "", |s, _| how(&how(s, 2), 3)),
    fx(T, "Flip horizontal", "", |s, _| how(s, 2)),
    fx(T, "Flip vertical", "", |s, _| how(s, 3)),
    fx(T, "Resize image", "Width=0..10000:0; Height=0..10000:0; Maintain aspect ratio?=0", |s, a| {
        let (sw, sh) = s.size();
        let (w, h) = match (a.n(0), a.n(1)) {
            (w, h) if w <= 0.0 && h <= 0.0 => (sw, sh),
            (w, h) if h <= 0.0 => (w, w * sh / sw),
            (w, h) if w <= 0.0 => (h * sw / sh, h),
            (w, h) if a.b(2) => {
                let k = (w / sw).min(h / sh);
                (sw * k, sh * k)
            }
            v => v,
        };
        scaled(s, w, h)
    }),
    fx(T, "Scale", "Width %=0..500:100; Height %=0..500:0", |s, a| {
        let (w, h) = (a.k(0), a.k(1));
        let (w, h) = if h <= 0.0 { (w, w) } else if w <= 0.0 { (h, h) } else { (w, h) };
        if w <= 0.0 { s.clone() } else { scaled(s, s.w as f32 * w, s.h as f32 * h) }
    }),
    fx(T, "Resize canvas", "Top=-1000..1000:0; Right=-1000..1000:0; Bottom=-1000..1000:0; Left=-1000..1000:0; Background color#=00000000", |s, a| {
        let c = a.c(4);
        let o = s.pad(a.i(3), a.i(0), a.i(1), a.i(2));
        o.map(|x, y, p| if x >= a.i(3) && y >= a.i(0) && x < a.i(3) + s.w && y < a.i(0) + s.h { p } else { c })
    }),
    fx(T, "Crop image", "X=0..10000:0; Y=0..10000:0; Width=1..10000:100; Height=1..10000:100", |s, a| {
        let r = crate::img::Rect::new(a.i(0), a.i(1), a.i(2), a.i(3)).intersect(&crate::img::Rect::new(0, 0, s.w, s.h));
        if r.empty() { s.clone() } else { Buf::new(r.w, r.h, |x, y| s.at(x + r.x, y + r.y)) }
    }),
    fx(T, "Auto crop image", "Tolerance=0..255:0", |s, a| {
        let c = s.at(0, 0);
        let same = |x: i32, y: i32| s.at(x, y).iter().zip(c).all(|(p, c)| (p - c).abs() <= a.n(0) + 0.5);
        let row = |y: i32| (0..s.w).all(|x| same(x, y));
        let col = |x: i32| (0..s.h).all(|y| same(x, y));
        let (Some(t), Some(l)) = ((0..s.h).find(|y| !row(*y)), (0..s.w).find(|x| !col(*x))) else { return s.clone() };
        let b = (0..s.h).rev().find(|y| !row(*y)).unwrap();
        let r = (0..s.w).rev().find(|x| !col(*x)).unwrap();
        Buf::new(r - l + 1, b - t + 1, |x, y| s.at(x + l, y + t))
    }),
    fx(T, "Rounded corners", "Corner radius=0..500:20", |s, a| {
        let r = a.n(0).min(half(s));
        s.map(|x, y, p| [p[0], p[1], p[2], p[3] * corner(x as f32 + 0.5, y as f32 + 0.5, s.w as f32, s.h as f32, r)])
    }),
    fx(T, "Skew", "Horizontally=-89..89:0; Vertically=-89..89:0; Auto resize?=1", |s, a| {
        let (kx, ky) = (a.n(0).to_radians().tan(), a.n(1).to_radians().tan());
        let (w, h) = s.size();
        let q = [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, y)| (x * w + y * h * kx, y * h + x * w * ky));
        let (o, nw, nh) = place(&q, s, a.b(2));
        if nw as i64 * nh as i64 > crate::img::MAX_PIXELS { s.clone() } else { quad(s, q.map(|p| (p.0 + o.0, p.1 + o.1)), nw, nh) }
    }),
    fx(T, "Rotate 3D", "Rotate X=-180..180:0; Rotate Y=-180..180:0; Rotate Z=-180..180:0; Auto resize?=1", |s, a| rotated(s, [a.n(0), a.n(1), a.n(2)], a.b(3))),
    fx(T, "3D box / Extrude", "Depth=0..500:50; Rotate X=-180..180:20; Rotate Y=-180..180:30; Rotate Z=-180..180:0; Auto resize?=1", |s, a| {
        let r = [a.n(1), a.n(2), a.n(3)];
        let (w, h) = s.size();
        let (f, b) = (turn3d(w, h, r, -a.n(0) / 2.0), turn3d(w, h, r, a.n(0) / 2.0));
        let pts: Vec<P> = f.iter().chain(&b).copied().collect();
        let (o, nw, nh) = place(&pts, s, a.b(4));
        let mv = |q: [P; 4]| q.map(|p| (p.0 + o.0, p.1 + o.1));
        let (f, b) = (mv(f), mv(b));
        let edge = |x: i32, y: i32| mul(s.at(x, y), 0.55);
        let sides = [([f[0], f[1], b[1], b[0]], edge(s.w / 2, 0), 0.8), ([f[1], f[2], b[2], b[1]], edge(s.w - 1, s.h / 2), 0.65), ([f[2], f[3], b[3], b[2]], edge(s.w / 2, s.h - 1), 0.5), ([f[3], f[0], b[0], b[3]], edge(0, s.h / 2), 0.7)];
        let under = Buf::paint(nw, nh, |c| {
            for (q, col, k) in sides {
                // Only faces that look at the camera.
                let area = (q[1].0 - q[0].0) * (q[2].1 - q[0].1) - (q[1].1 - q[0].1) * (q[2].0 - q[0].0);
                if area < 0.0 {
                    let g = c.geometry(q[0], &[Seg::Line(q[1]), Seg::Line(q[2]), Seg::Line(q[3])], true);
                    c.fill_geo(&g, [col[0] / 255.0 * k * 1.6, col[1] / 255.0 * k * 1.6, col[2] / 255.0 * k * 1.6, 1.0]);
                }
            }
        });
        quad(s, f, nw, nh).below(&under)
    }),
    fx(T, "Perspective warp", "Top left X=-500..500:0; Top left Y=-500..500:0; Top right X=-500..500:0; Top right Y=-500..500:0; Bottom right X=-500..500:0; Bottom right Y=-500..500:0; Bottom left X=-500..500:0; Bottom left Y=-500..500:0", |s, a| {
        let (w, h) = s.size();
        let q = [(a.n(0), a.n(1)), (w + a.n(2), a.n(3)), (w + a.n(4), h + a.n(5)), (a.n(6), h + a.n(7))];
        quad(s, q, s.w, s.h)
    }),
    fx(D, "Pinch / bulge", "Strength=-100..100:35; Radius %=1..100:50; Center X %=0..100:50; Center Y %=0..100:50", |s, a| {
        radial(s, center(s, a, 2), a.k(1) * half(s) * 2.0, |t| (t.powf(a.k(0) * 1.2).clamp(0.05, 4.0), 0.0))
    }),
    fx(D, "Twirl", "Angle=-360..360:90; Radius %=1..100:50; Center X %=0..100:50; Center Y %=0..100:50", |s, a| {
        radial(s, center(s, a, 2), a.k(1) * half(s) * 2.0, |t| (1.0, -a.n(0).to_radians() * (1.0 - t).powi(2)))
    }),
    fx(D, "Fisheye lens", "Strength=0..100:58; Radius %=1..100:100; Center X %=0..100:50; Center Y %=0..100:50", |s, a| {
        let k = a.k(0);
        radial(s, center(s, a, 2), a.k(1) * half(s) * 1.42, |t| (lerp(1.0, (t * std::f32::consts::FRAC_PI_2 * 0.98).tan() / 31.0 / t.max(0.02) + t * 0.55, k).min(1.0), 0.0))
    }),
    fx(D, "Glass sphere", "Radius %=10..100:50; Refraction=0.1..2:1.5", |s, a| {
        let (c, rad) = ((s.w as f32 / 2.0, s.h as f32 / 2.0), a.k(0) * half(s));
        let o = radial(s, c, rad, |t| {
            let z = (1.0 - t * t).sqrt();
            (lerp(1.0, z - 0.35 * (1.0 - z), a.n(1) - 0.5).clamp(-1.0, 1.6), 0.0)
        });
        o.map(|x, y, p| {
            let (dx, dy) = ((x as f32 - c.0) / rad, (y as f32 - c.1) / rad);
            let d = dx.hypot(dy);
            if d >= 1.0 {
                return p;
            }
            let hi = (1.0 - (dx + 0.4).hypot(dy + 0.45) * 2.6).max(0.0).powi(2) * 190.0;
            add(mul(p, 1.0 - d.powi(6) * 0.45), grey(1.0), hi)
        })
    }),
    fx(D, "Cylinder wrap", "Orientation|Vertical,Horizontal=0; Curvature=0..100:65; Edge shading=0..100:35", |s, a| {
        let v = a.i(0) == 0;
        let n = if v { s.w } else { s.h } as f32;
        let k = a.k(1);
        let o = s.warp(|x, y| {
            let u = (if v { x } else { y } / n * 2.0 - 1.0).clamp(-1.0, 1.0);
            let q = (lerp(u, u.asin() / std::f32::consts::FRAC_PI_2, k) + 1.0) / 2.0 * n;
            if v { (q, y) } else { (x, q) }
        });
        o.map(|x, y, p| {
            let u = if v { x } else { y } as f32 / n * 2.0 - 1.0;
            mul(p, 1.0 - u.abs().powi(3) * a.k(2))
        })
    }),
    fx(D, "Fold crease warp", "Orientation|Vertical,Horizontal=0; Fold count=1..10:3; Fold depth=0..100:30; Shadow strength=0..100:40", |s, a| {
        let v = a.i(0) == 0;
        let n = if v { s.w } else { s.h } as f32;
        let m = if v { s.h } else { s.w } as f32;
        let wave = |t: f32| {
            let f = (t / n * (a.n(1) + 1.0)).fract();
            1.0 - (f * 2.0 - 1.0).abs()
        };
        let o = s.warp(|x, y| {
            let (t, q) = if v { (x, y) } else { (y, x) };
            let q = m / 2.0 + (q - m / 2.0) * (1.0 + a.k(2) * 0.25 * wave(t));
            if v { (t, q) } else { (q, t) }
        });
        o.map(|x, y, p| {
            let t = if v { x } else { y } as f32;
            let side = (t / n * (a.n(1) + 1.0)).fract() - 0.5;
            mul(p, 1.0 - a.k(3) * wave(t) * if side > 0.0 { 0.7 } else { 0.25 })
        })
    }),
    fx(D, "Page curl", "Corner|Top left,Top right,Bottom left,Bottom right=3; Curl size=5..80:28; Curl depth=0..100:55; Shadow strength=0..100:60; Back color#=f8f4ec", |s, a| {
        let (w, h) = s.size();
        let (fx_, fy) = (a.i(0) % 2 == 0, a.i(0) < 2);
        let d = a.k(1) * w.min(h) * 1.4;
        let r = d * (0.12 + 0.3 * a.k(2));
        let back = a.c(4);
        s.map(|x, y, p| {
            // Distance to the fold line, positive on the curled side.
            let (ux, uy) = (if fx_ { w - x as f32 } else { x as f32 }, if fy { h - y as f32 } else { y as f32 });
            let t = (ux - w + uy - h) / 2f32.sqrt() + d;
            if t > r {
                return [0.0; 4];
            }
            if t > 0.0 {
                // The turned page: a cylinder that shows its back.
                let k = (t / r).clamp(0.0, 1.0);
                return mul(back, 0.72 + 0.28 * (k * std::f32::consts::PI).sin());
            }
            if t > -r * 1.2 {
                let k = 1.0 + t / (r * 1.2);
                if k > 0.35 {
                    return mul(back, 0.82 + 0.18 * (1.0 - k));
                }
                return mul(p, 1.0 - a.k(3) * 0.6 * (k / 0.35));
            }
            p
        })
    }),
    fx(D, "Liquify push / smudge", "Angle=0..360:0; Distance=-200..200:40; Radius %=1..100:25; Smudge=0..100:35; Center X %=0..100:50; Center Y %=0..100:50", |s, a| {
        let c = center(s, a, 4);
        let rad = a.k(2) * half(s) * 2.0;
        let (sn, cs) = a.n(0).to_radians().sin_cos();
        s.map(|x, y, p| {
            let k = 1.0 - (x as f32 - c.0).hypot(y as f32 - c.1) / rad;
            if k <= 0.0 {
                return p;
            }
            let k = k * k * (3.0 - 2.0 * k) * a.n(1);
            let n = 1 + (a.k(3) * 12.0) as i32;
            let mut t = [0.0; 4];
            for i in 0..n {
                let m = k * (1.0 - i as f32 / n as f32 * a.k(3));
                let q = s.get(x as f32 - cs * m, y as f32 - sn * m);
                (0..4).for_each(|c| t[c] += q[c] / n as f32);
            }
            t
        })
    }),
    fx(D, "Wave distortion", "Amplitude=1..100:20; Wavelength=10..500:100; Direction|Horizontal,Vertical,Both=0", |s, a| {
        let w = |t: f32| (t * std::f32::consts::TAU / a.n(1)).sin() * a.n(0);
        s.warp(|x, y| (if a.i(2) != 1 { x + w(y) } else { x }, if a.i(2) != 0 { y + w(x) } else { y }))
    }),
    fx(D, "Ripple refraction", "Amplitude=0..80:12; Wavelength=4..400:32; Phase=-360..360:0; Refraction=0..100:35; Center X %=0..100:50; Center Y %=0..100:50", |s, a| {
        let c = center(s, a, 4);
        s.map(|x, y, _| {
            let (dx, dy) = (x as f32 - c.0, y as f32 - c.1);
            let d = dx.hypot(dy).max(1e-3);
            let t = d / a.n(1) * std::f32::consts::TAU + a.n(2).to_radians();
            let m = t.sin() * a.n(0) / d;
            add(s.get(x as f32 + dx * m, y as f32 + dy * m), grey(1.0), t.cos() * a.k(3) * 40.0)
        })
    }),
    fx(D, "Polar warp", "Mode|Cartesian to polar,Polar to cartesian=0; Rotation=-360..360:0; Radius scale=20..200:100; Center X %=0..100:50; Center Y %=0..100:50", |s, a| {
        let c = center(s, a, 3);
        let (w, h) = s.size();
        let rad = half(s) * a.k(2);
        let tau = std::f32::consts::TAU;
        s.warp(|x, y| {
            if a.i(0) == 0 {
                let (dx, dy) = (x - c.0, y - c.1);
                (((dy.atan2(dx) + a.n(1).to_radians()) / tau).rem_euclid(1.0) * w, dx.hypot(dy) / rad * h)
            } else {
                let (sn, cs) = (x / w * tau + a.n(1).to_radians()).sin_cos();
                (c.0 + cs * y / h * rad, c.1 + sn * y / h * rad)
            }
        })
    }),
    fx(D, "Kaleidoscope", "Segments=2..24:8; Rotation=0..360:0; Zoom=20..300:100; Center X %=0..100:50; Center Y %=0..100:50", |s, a| {
        let c = center(s, a, 3);
        let seg = std::f32::consts::TAU / a.n(0);
        s.warp(|x, y| {
            let (dx, dy) = (x - s.w as f32 / 2.0, y - s.h as f32 / 2.0);
            let t = (dy.atan2(dx) + a.n(1).to_radians()).rem_euclid(seg);
            let t = if t > seg / 2.0 { seg - t } else { t };
            let d = dx.hypot(dy) / a.k(2);
            let mir = |v: f32, n: f32| {
                let v = v.rem_euclid(2.0 * n);
                if v > n { 2.0 * n - v } else { v }
            };
            (mir(c.0 + t.cos() * d, s.w as f32), mir(c.1 + t.sin() * d, s.h as f32))
        })
    }),
    fx(D, "Displacement map", "Map file@; Amount X=-200..200:20; Amount Y=-200..200:20", |s, a| {
        let m = if a.t(0).is_empty() { None } else { Image::load(std::path::Path::new(a.t(0))).ok() }.map(|i| Buf::of(&i)).unwrap_or_else(|| s.clone());
        s.map(|x, y, _| {
            let q = m.get(x as f32 * m.w as f32 / s.w as f32, y as f32 * m.h as f32 / s.h as f32);
            s.get(x as f32 + (q[0] / 127.5 - 1.0) * a.n(1), y as f32 + (q[1] / 127.5 - 1.0) * a.n(2))
        })
    }),
    fx(D, "Mirror tiles", "Columns=1..16:3; Rows=1..16:3; Mirror columns?=1; Mirror rows?=1", |s, a| {
        let (w, h) = s.size();
        s.warp(|x, y| {
            let f = |v: f32, n: f32, size: f32, mirror: bool| {
                let t = v / size * n;
                let k = t.fract();
                (if mirror && t as i32 % 2 == 1 { 1.0 - k } else { k }) * size
            };
            (f(x, a.n(0), w, a.b(2)), f(y, a.n(1), h, a.b(3)))
        })
    }),
    fx(D, "Tile repeat", "Columns=2..10:3; Rows=2..10:3", |s, a| {
        let (w, h) = s.size();
        s.warp(|x, y| ((x / w * a.n(0)).fract() * w, (y / h * a.n(1)).fract() * h))
    }),
    fx(D, "Tile shuffle", "Columns=2..20:4; Rows=2..20:4; Gap=0..10:0; Gap color#=000000", |s, a| {
        let (cols, rows) = (a.i(0), a.i(1));
        let mut order: Vec<i32> = (0..cols * rows).collect();
        let mut r = Rng(11);
        for i in (1..order.len()).rev() {
            order.swap(i, (r.f() * (i as f32 + 0.999)) as usize);
        }
        let (tw, th) = (s.w as f32 / cols as f32, s.h as f32 / rows as f32);
        s.map(|x, y, _| {
            let (x, y) = (x as f32, y as f32);
            let (cx, cy) = (((x / tw) as i32).min(cols - 1), ((y / th) as i32).min(rows - 1));
            let (ox, oy) = (x - cx as f32 * tw, y - cy as f32 * th);
            let g = a.n(2) / 2.0;
            if g > 0.0 && (ox < g || oy < g || ox > tw - g || oy > th - g) {
                return a.c(3);
            }
            let t = order[(cy * cols + cx) as usize];
            s.get((t % cols) as f32 * tw + ox, (t / cols) as f32 * th + oy)
        })
    }),
    fx(D, "Symmetry", "Direction|Left to right,Right to left,Top to bottom,Bottom to top=0", |s, a| {
        s.map(|x, y, p| match a.i(0) {
            0 if x >= s.w / 2 => s.at(s.w - 1 - x, y),
            1 if x < s.w / 2 => s.at(s.w - 1 - x, y),
            2 if y >= s.h / 2 => s.at(x, s.h - 1 - y),
            3 if y < s.h / 2 => s.at(x, s.h - 1 - y),
            _ => p,
        })
    }),
];
fn scaled(s: &Buf, w: f32, h: f32) -> Buf {
    let (w, h) = (w.round().max(1.0) as i32, h.round().max(1.0) as i32);
    if w > crate::img::MAX_SIDE || h > crate::img::MAX_SIDE || w as i64 * h as i64 > crate::img::MAX_PIXELS {
        return s.clone();
    }
    s.image().scaled(w, h).map(|i| Buf::of(&i)).unwrap_or_else(|_| s.clone())
}
/// Coverage of a rounded rectangle at a pixel centre.
pub fn corner(x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let dx = (r - x).max(x - (w - r)).max(0.0);
    let dy = (r - y).max(y - (h - r)).max(0.0);
    (r - dx.hypot(dy) + 0.5).clamp(0.0, 1.0)
}
