//! Blur, light, print, glitch and texture filters.
use super::*;
use std::f32::consts::{PI, TAU};
const B: &str = "Blur";
const L: &str = "Light";
const S: &str = "Stylize";
const G: &str = "Glitch";
const X: &str = "Texture";

fn cen(s: &Buf, a: &Args, i: usize) -> P {
    (a.k(i) * s.w as f32, a.k(i + 1) * s.h as f32)
}
/// 0 in the centre, 1 in the corners.
fn vig(s: &Buf, x: i32, y: i32) -> f32 {
    (x as f32 / s.w as f32 - 0.5).hypot(y as f32 / s.h as f32 - 0.5) / 0.7072
}
fn grain(p: Px, x: i32, y: i32, k: f32) -> Px {
    let g = (hash(x, y, 91) - 0.5) * k;
    [p[0] + g, p[1] + g, p[2] + g, p[3]]
}
/// Only the bright parts.
fn bright(s: &Buf, t: f32, knee: f32) -> Buf {
    s.each(|p| {
        let k = smooth(t - knee - 1.0, t + knee + 1.0, lum(p));
        [p[0] * k, p[1] * k, p[2] * k, 255.0]
    })
}
fn warm(p: Px, k: f32) -> Px {
    [p[0] + 40.0 * k, p[1] + 10.0 * k, p[2] - 35.0 * k, p[3]]
}
fn line_blur(s: &Buf, dx: f32, dy: f32, n: i32) -> Buf {
    s.map(|x, y, _| {
        let mut t = [0f32; 4];
        for i in 0..n {
            let k = i as f32 / (n - 1).max(1) as f32 - 0.5;
            let q = s.get(x as f32 + dx * k, y as f32 + dy * k);
            (0..3).for_each(|c| t[c] += q[c] * q[3]);
            t[3] += q[3];
        }
        let a = t[3].max(1e-3);
        [t[0] / a, t[1] / a, t[2] / a, t[3] / n as f32]
    })
}
fn split(s: &Buf, r: P, g: P, b: P) -> Buf {
    s.map(|x, y, p| {
        let f = |o: P, c: usize| s.get(x as f32 - o.0, y as f32 - o.1)[c];
        [f(r, 0), f(g, 1), f(b, 2), p[3]]
    })
}
fn scan(y: i32, k: f32, every: i32) -> f32 {
    if y % every < every / 2 { 1.0 } else { 1.0 - k }
}
/// Kuwahara: the mean of the quietest quadrant.
fn kuwahara(s: &Buf, r: i32) -> Buf {
    s.map(|x, y, p| {
        let mut best = (f32::MAX, p);
        for (sx, sy) in [(-1, -1), (1, -1), (-1, 1), (1, 1)] {
            let (mut m, mut q, n) = ([0f32; 3], 0f32, ((r + 1) * (r + 1)) as f32);
            for j in 0..=r {
                for i in 0..=r {
                    let v = s.at(x + i * sx, y + j * sy);
                    (0..3).for_each(|c| m[c] += v[c]);
                    q += lum(v) * lum(v);
                }
            }
            let m = m.map(|v| v / n);
            let var = q / n - lum([m[0], m[1], m[2], 0.0]).powi(2);
            if var < best.0 {
                best = (var, [m[0], m[1], m[2], p[3]]);
            }
        }
        best.1
    })
}
fn cell_mosaic(s: &Buf, size: f32, jitter: f32, seed: u32, f: impl Fn(Px, f32, f32, (i32, i32), i32, i32) -> Px + Sync) -> Buf {
    let soft = s.blur(size / 5.0);
    s.map(|x, y, p| {
        let (d, gap, id, at) = cells(x as f32, y as f32, size, jitter, seed);
        let mut q = soft.get(at.0, at.1);
        q[3] = p[3];
        f(q, d, gap, id, x, y)
    })
}
/// Hexagon grid: (centre, distance to the edge).
fn hexagon(x: f32, y: f32, r: f32) -> (P, f32) {
    let (w, h) = (r * 3f32.sqrt(), r * 1.5);
    let row = (y / h).round();
    let mut best = ((0.0, 0.0), f32::MAX, f32::MAX);
    for j in -1..=1 {
        let ry = row + j as f32;
        let off = if (ry as i32).rem_euclid(2) == 1 { w / 2.0 } else { 0.0 };
        for i in [((x - off) / w).floor(), ((x - off) / w).ceil()] {
            let c = (i * w + off, ry * h);
            let d = (c.0 - x).hypot(c.1 - y);
            if d < best.1 {
                best = (c, d, best.1);
            } else if d < best.2 {
                best.2 = d;
            }
        }
    }
    (best.0, (best.2 - best.1) / 2.0)
}
fn triangle(x: f32, y: f32, s: f32) -> P {
    let h = s * 0.866;
    let row = (y / h).floor();
    let fy = y / h - row;
    let odd = row as i32 & 1 == 1;
    let u = x / s + if odd { 0.5 } else { 0.0 };
    let (cx, fx) = (u.floor(), u.fract());
    let up = (fx - 0.5).abs() * 2.0 < fy;
    let c = if up { cx + 0.5 } else if fx < 0.5 { cx } else { cx + 1.0 };
    ((c - if odd { 0.5 } else { 0.0 }) * s, (row + if up { 0.66 } else { 0.33 }) * h)
}
fn text_cells(s: &Buf, cell: i32, chars: &str, ink: impl Fn(Px, f32, i32, i32) -> Option<(usize, Color)>) -> Buf {
    let set: Vec<String> = if chars.is_empty() { vec!["#".into()] } else { chars.chars().map(String::from).collect() };
    let b = s.blocks(cell);
    let f = Font { family: "Consolas".into(), size: cell as f32 * 1.1, weight: 700, italic: false };
    Buf::paint(s.w, s.h, |c| {
        let glyphs: Vec<_> = set.iter().map(|t| c.gpu.layout(t, &f, cell as f32, cell as f32, Align::Center, false)).collect();
        for y in 0..b.h {
            for x in 0..b.w {
                let p = b.at(x, y);
                if let Some((i, col)) = ink(p, lum(p) / 255.0, x, y) {
                    c.text_layout(&glyphs[i % glyphs.len()], ((x * cell) as f32, (y * cell) as f32 - cell as f32 * 0.12), col);
                }
            }
        }
    })
}
fn heat(v: f32) -> Px {
    let stops = [[0.0, 0.0, 40.0], [70.0, 0.0, 150.0], [200.0, 20.0, 110.0], [255.0, 110.0, 0.0], [255.0, 225.0, 40.0], [255.0, 255.0, 235.0]];
    let t = v.clamp(0.0, 1.0) * 5.0;
    let i = (t as usize).min(4);
    let k = t - i as f32;
    [0, 1, 2, 3].map(|c| if c == 3 { 255.0 } else { lerp(stops[i][c], stops[i + 1][c], k) })
}
fn droplets(s: &Buf, size: f32, density: f32, seed: u32, x: f32, y: f32) -> Option<(P, f32)> {
    let _ = s;
    let (cx, cy) = ((x / size).floor() as i32, (y / size).floor() as i32);
    for j in cy - 1..=cy + 1 {
        for i in cx - 1..=cx + 1 {
            if hash(i, j, seed) > density {
                continue;
            }
            let r = size * (0.12 + 0.35 * hash(i, j, seed + 1));
            let c = ((i as f32 + hash(i, j, seed + 2)) * size, (j as f32 + hash(i, j, seed + 3)) * size);
            let d = ((x - c.0) / r, (y - c.1) / r);
            let l = d.0.hypot(d.1);
            if l < 1.0 {
                return Some((d, l));
            }
        }
    }
    None
}
/// Tall streaks that start at random columns: 0..1 strength at a point.
fn drip(x: i32, y: f32, h: f32, step: i32, density: f32, len: f32, seed: u32) -> f32 {
    let c = x.div_euclid(step);
    if hash(c, 0, seed) > density {
        return 0.0;
    }
    let mid = (c as f32 + 0.5) * step as f32;
    let top = hash(c, 1, seed) * h * 0.6;
    let l = len * h * (0.2 + 0.8 * hash(c, 2, seed));
    if y < top || y > top + l {
        return 0.0;
    }
    let w = step as f32 * (0.1 + 0.3 * hash(c, 3, seed)) * (1.0 - (y - top) / l * 0.5);
    (1.0 - (x as f32 - mid).abs() / w).clamp(0.0, 1.0)
}
fn dither(s: &Buf, a: &Args) -> Buf {
    let quant = |p: Px| -> Px {
        let f = |v: f32, n: f32| (v.clamp(0.0, 255.0) / 255.0 * n).round() / n * 255.0;
        match a.i(1) {
            0 => grey(f(lum(p), 1.0)),
            1 => [f(p[0], 5.0), f(p[1], 5.0), f(p[2], 5.0), 255.0],
            2 => [f(p[0], 7.0), f(p[1], 7.0), f(p[2], 3.0), 255.0],
            _ => grey(f(lum(p), 3.0)),
        }
    };
    let k = a.k(3);
    if a.i(0) == 1 {
        const M: [f32; 16] = [0.0, 8.0, 2.0, 10.0, 12.0, 4.0, 14.0, 6.0, 3.0, 11.0, 1.0, 9.0, 15.0, 7.0, 13.0, 5.0];
        let span = [255.0, 51.0, 42.0, 85.0][a.i(1).clamp(0, 3) as usize];
        return s.map(|x, y, p| {
            let t = (M[(y % 4 * 4 + x % 4) as usize] / 16.0 - 0.47) * span * k;
            let q = quant([p[0] + t, p[1] + t, p[2] + t, 0.0]);
            [q[0], q[1], q[2], p[3]]
        });
    }
    let mut w = s.clone();
    for y in 0..s.h {
        let back = a.b(2) && y % 2 == 1;
        for i in 0..s.w {
            let x = if back { s.w - 1 - i } else { i };
            let at = (y * s.w + x) as usize;
            let p = w.p[at];
            let q = quant(p);
            w.p[at] = [q[0], q[1], q[2], p[3]];
            let e = [p[0] - q[0], p[1] - q[1], p[2] - q[2]];
            let d = if back { -1 } else { 1 };
            for (dx, dy, f) in [(d, 0, 7.0), (-d, 1, 3.0), (0, 1, 5.0), (d, 1, 1.0)] {
                let (nx, ny) = (x + dx, y + dy);
                if nx >= 0 && nx < s.w && ny < s.h {
                    let n = &mut w.p[(ny * s.w + nx) as usize];
                    (0..3).for_each(|c| n[c] += e[c] * f / 16.0 * k);
                }
            }
        }
    }
    w
}
fn pixel_sort(s: &Buf, a: &Args) -> Buf {
    let vertical = a.i(0) == 1;
    let src = if vertical { Buf::new(s.h, s.w, |x, y| s.at(y, x)) } else { s.clone() };
    let key = |p: &Px| if a.i(1) == 0 { lum(*p) } else { hsv(*p)[0] * 255.0 };
    let (lo, hi) = (a.k(2) * 255.0, a.k(3) * 255.0);
    let (min, max) = (a.i(4) as usize, a.i(5).max(2) as usize);
    let mut o = src.clone();
    let w = src.w as usize;
    o.p.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
        let mut i = 0;
        while i < w {
            let inside = |p: &Px| (lo..=hi).contains(&key(p));
            if !inside(&row[i]) {
                i += 1;
                continue;
            }
            let end = (i..(i + max).min(w)).find(|j| !inside(&row[*j])).unwrap_or((i + max).min(w));
            if end - i >= min && hash(i as i32, y as i32, 4) < a.k(6) {
                row[i..end].sort_by(|a, b| key(a).total_cmp(&key(b)));
            }
            i = end;
        }
    });
    if vertical { Buf::new(s.w, s.h, |x, y| o.at(y, x)) } else { o }
}
/// Border-colour model: pixels close to a frequent edge colour, connected to the edge, become clear.
fn remove_background(s: &Buf, a: &Args) -> Buf {
    let k = (320.0 / s.w.max(s.h) as f32).min(1.0);
    let small = Buf::of(&s.blur(0.6 / k).image().scaled((s.w as f32 * k).max(1.0) as i32, (s.h as f32 * k).max(1.0) as i32).unwrap_or_else(|_| s.image()));
    let mut edge: Vec<Px> = vec![];
    for x in 0..small.w {
        edge.extend([small.at(x, 0), small.at(x, small.h - 1)]);
    }
    for y in 0..small.h {
        edge.extend([small.at(0, y), small.at(small.w - 1, y)]);
    }
    // A few k-means rounds over the edge colours.
    let mut c: Vec<Px> = (0..6).map(|i| edge[i * edge.len() / 6]).collect();
    let d2 = |a: &Px, b: &Px| (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>();
    for _ in 0..8 {
        let mut sum = vec![[0f32; 4]; c.len()];
        for p in &edge {
            let i = (0..c.len()).min_by(|a, b| d2(p, &c[*a]).total_cmp(&d2(p, &c[*b]))).unwrap();
            (0..3).for_each(|k| sum[i][k] += p[k]);
            sum[i][3] += 1.0;
        }
        for (c, s) in c.iter_mut().zip(sum).filter(|v| v.1[3] > 0.0) {
            *c = [s[0] / s[3], s[1] / s[3], s[2] / s[3], 255.0];
        }
    }
    let limit = 12.0 + a.k(0) * 130.0;
    let (cx, cy) = (small.w as f32 / 2.0, small.h as f32 / 2.0);
    let like = |x: i32, y: i32| {
        let p = small.at(x, y);
        let near = c.iter().map(|c| d2(&p, c)).fold(f32::MAX, f32::min).sqrt();
        let mid = 1.0 - ((x as f32 - cx) / cx).hypot((y as f32 - cy) / cy).min(1.0);
        near < limit * (1.0 - a.k(1) * mid)
    };
    let mut mask = vec![255.0f32; small.p.len()];
    let mut todo: Vec<(i32, i32)> = (0..small.w).flat_map(|x| [(x, 0), (x, small.h - 1)]).chain((0..small.h).flat_map(|y| [(0, y), (small.w - 1, y)])).collect();
    while let Some((x, y)) = todo.pop() {
        if x < 0 || y < 0 || x >= small.w || y >= small.h || mask[(y * small.w + x) as usize] == 0.0 || !like(x, y) {
            continue;
        }
        mask[(y * small.w + x) as usize] = 0.0;
        todo.extend([(x + 1, y), (x - 1, y), (x, y + 1), (x, y - 1)]);
    }
    let m = Buf { w: small.w, h: small.h, p: mask.into_iter().map(grey).collect() }.blur(0.5 + a.n(2) * k * 0.5);
    s.map(|x, y, p| {
        let v = m.get((x as f32 + 0.5) * k - 0.5, (y as f32 + 0.5) * k - 0.5)[0] / 255.0;
        [p[0], p[1], p[2], p[3] * smooth(0.35, 0.65, v)]
    })
}
fn lens(s: &Buf, r: i32, threshold: f32, boost: f32) -> Buf {
    s.map(|x, y, p| {
        let mut t = [0f32; 4];
        for j in -r..=r {
            for i in -r..=r {
                if i * i + j * j <= r * r {
                    let q = s.at(x + i, y + j);
                    let w = 1.0 + if lum(q) > threshold { boost * 4.0 } else { 0.0 };
                    (0..3).for_each(|c| t[c] += q[c] * w);
                    t[3] += w;
                }
            }
        }
        [t[0] / t[3], t[1] / t[3], t[2] / t[3], p[3]]
    })
}
fn rays(s: &Buf, src: &Buf, len: f32, turn: f32, arms: i32, k: f32, tint: Px) -> Buf {
    let _ = s;
    let mut out = src.each(|p| [0.0, 0.0, 0.0, p[3]]);
    for i in 0..arms {
        let (sn, cs) = (turn + i as f32 * PI / arms as f32).sin_cos();
        let l = line_blur(src, cs * len * 2.0, sn * len * 2.0, (len as i32).clamp(8, 48));
        out = out.map(|x, y, p| {
            let q = l.at(x, y);
            [p[0] + q[0] * tint[0] * k, p[1] + q[1] * tint[1] * k, p[2] + q[2] * tint[2] * k, p[3]]
        });
    }
    out
}

pub const LIST: &[Fx] = &[
    // ---- blur and sharpen ----
    fx(B, "Blur", "Radius=1..200:10", |s, a| s.blur(a.n(0) / 2.0)),
    fx(B, "Gaussian blur", "Radius=1..200:15", |s, a| s.blur(a.n(0) / 3.0)),
    fx(B, "Motion blur", "Distance=1..200:12; Angle=0..360:0", |s, a| {
        let (sn, cs) = a.n(1).to_radians().sin_cos();
        line_blur(s, cs * a.n(0), sn * a.n(0), a.i(0).clamp(2, 100))
    }),
    fx(B, "Zoom blur", "Strength=0..100:35; Samples=4..64:24; Center X=0..100:50; Center Y=0..100:50", |s, a| {
        let c = cen(s, a, 2);
        let n = a.i(1);
        s.map(|x, y, p| {
            let mut t = [0f32; 3];
            for i in 0..n {
                let k = 1.0 - a.k(0) * 0.5 * i as f32 / n as f32;
                let q = s.get(c.0 + (x as f32 - c.0) * k, c.1 + (y as f32 - c.1) * k);
                (0..3).for_each(|c| t[c] += q[c] / n as f32);
            }
            [t[0], t[1], t[2], p[3]]
        })
    }),
    fx(B, "Spin blur", "Angle=0..180:20; Samples=4..64:24; Center X=0..100:50; Center Y=0..100:50", |s, a| {
        let c = cen(s, a, 2);
        let n = a.i(1);
        s.map(|x, y, p| {
            let mut t = [0f32; 3];
            let (dx, dy) = (x as f32 - c.0, y as f32 - c.1);
            for i in 0..n {
                let (sn, cs) = ((i as f32 / n as f32 - 0.5) * a.n(0).to_radians()).sin_cos();
                let q = s.get(c.0 + dx * cs - dy * sn, c.1 + dx * sn + dy * cs);
                (0..3).for_each(|c| t[c] += q[c] / n as f32);
            }
            [t[0], t[1], t[2], p[3]]
        })
    }),
    fx(B, "Lens blur (bokeh)", "Radius=1..15:8; Highlight threshold=0..100:70; Highlight boost=0..200:85", |s, a| lens(s, a.i(0), a.n(1) * 2.55, a.k(2))),
    fx(B, "Surface blur", "Radius=1..8:3; Threshold=1..100:24", |s, a| {
        let r = a.i(0);
        s.map(|x, y, p| {
            let mut t = [0f32; 4];
            for j in -r..=r {
                for i in -r..=r {
                    let q = s.at(x + i, y + j);
                    let d = (0..3).map(|c| (q[c] - p[c]).abs()).fold(0.0, f32::max);
                    let w = (1.0 - d / (a.n(1) * 2.5)).max(0.0);
                    (0..3).for_each(|c| t[c] += q[c] * w);
                    t[3] += w;
                }
            }
            [t[0] / t[3], t[1] / t[3], t[2] / t[3], p[3]]
        })
    }),
    fx(B, "Tilt-shift", "Mode|Linear,Radial=0; Blur radius=0..30:12; Focus size=5..90:30; Focus position X=0..100:50; Focus position Y=0..100:50; Falloff=1..60:24; Saturation boost=0..100:35", |s, a| {
        let (b1, b2) = (s.blur(a.n(1) / 5.0), s.blur(a.n(1) / 2.0));
        let c = cen(s, a, 3);
        s.map(|x, y, p| {
            let d = if a.i(0) == 0 { (y as f32 - c.1).abs() / s.h as f32 } else { (x as f32 - c.0).hypot(y as f32 - c.1) / s.w.min(s.h) as f32 };
            let k = smooth(a.k(2) / 2.0, a.k(2) / 2.0 + a.k(5), d);
            let q = if k < 0.5 { mixp(p, b1.at(x, y), k * 2.0) } else { mixp(b1.at(x, y), b2.at(x, y), k * 2.0 - 1.0) };
            let q = saturate(q, 1.0 + a.k(6));
            [q[0], q[1], q[2], p[3]]
        })
    }),
    fx(B, "Miniature", "Blur radius=2..40:15; Focus position %=10..90:50; Focus band %=5..50:20; Saturation boost=0..50:20", |s, a| {
        let b = s.blur(a.n(0) / 2.5);
        s.map(|x, y, p| {
            let d = (y as f32 / s.h as f32 - a.k(1)).abs();
            let q = mixp(p, b.at(x, y), smooth(a.k(2) / 2.0, a.k(2) / 2.0 + 0.25, d));
            saturate(contrast(q, 1.06), 1.0 + a.k(3) * 2.0)
        })
    }),
    fx(B, "Sharpen", "Strength=0..100:50", |s, a| {
        let k = a.k(0) * 1.5;
        s.conv([0.0, -k, 0.0, -k, 1.0 + 4.0 * k, -k, 0.0, -k, 0.0], 1.0, 0.0)
    }),
    fx(B, "Unsharp mask", "Radius=1..100:5; Amount=0..500:150; Threshold=0..255:0", |s, a| {
        let b = s.blur(a.n(0) / 2.0);
        s.map(|x, y, p| {
            let q = b.at(x, y);
            if (lum(p) - lum(q)).abs() < a.n(2) {
                return p;
            }
            let f = |c: usize| p[c] + (p[c] - q[c]) * a.k(1);
            [f(0), f(1), f(2), p[3]]
        })
    }),
    fx(B, "Smooth", "", |s, _| s.conv([1.0; 9], 9.0, 0.0)),
    fx(B, "Mean removal", "", |s, _| s.conv([-1.0, -1.0, -1.0, -1.0, 9.0, -1.0, -1.0, -1.0, -1.0], 1.0, 0.0)),
    fx(B, "Median filter", "Radius=1..5:1", |s, a| {
        let r = a.i(0);
        s.map(|x, y, p| {
            let mut v: Vec<Px> = (-r..=r).flat_map(|j| (-r..=r).map(move |i| (i, j))).map(|(i, j)| s.at(x + i, y + j)).collect();
            let m = v.len() / 2;
            let mut f = |c: usize| v.select_nth_unstable_by(m, |a, b| a[c].total_cmp(&b[c])).1[c];
            [f(0), f(1), f(2), p[3]]
        })
    }),
    fx(B, "Convolution matrix", "X0 Y0=-99..99:0; X1 Y0=-99..99:0; X2 Y0=-99..99:0; X0 Y1=-99..99:0; X1 Y1=-99..99:1; X2 Y1=-99..99:0; X0 Y2=-99..99:0; X1 Y2=-99..99:0; X2 Y2=-99..99:0; Factor=0.01..10:1; Offset=-255..255:0", |s, a| {
        s.conv(std::array::from_fn(|i| a.n(i)), a.n(9).max(0.01), a.n(10))
    }),
    // ---- light ----
    fx(L, "Bloom", "Threshold=0..100:65; Soft knee=0..100:35; Radius=1..100:24; Intensity=0..200:85", |s, a| {
        let b = bright(s, a.n(0) * 2.55, a.n(1) * 1.2).blur(a.n(2) / 2.0);
        s.map(|x, y, p| screen(p, b.at(x, y), a.k(3)))
    }),
    fx(L, "Dream glow", "Blur radius=1..50:15; Blend opacity=0..100:50", |s, a| {
        let b = s.blur(a.n(0) / 2.0);
        s.map(|x, y, p| mixp(p, screen(p, b.at(x, y), 1.0), a.k(1)))
    }),
    fx(L, "Soft diffusion", "Amount=0..100:52; Radius=0..30:12; Highlight bloom=0..100:40; Contrast softening=0..100:28; Warmth=0..100:22", |s, a| {
        let b = s.blur(a.n(1) / 2.0);
        s.map(|x, y, p| {
            let q = b.at(x, y);
            let o = screen(mixp(p, q, a.k(0) * 0.6), q, a.k(2) * 0.5 * lum(q) / 255.0);
            warm(contrast(o, 1.0 - a.k(3) * 0.35), a.k(4) * 0.4)
        })
    }),
    fx(L, "Halation", "Threshold=0..100:72; Radius=1..100:18; Strength=0..150:60; Warmth=0..100:70", |s, a| {
        let b = bright(s, a.n(0) * 2.55, 20.0).blur(a.n(1) / 1.5);
        s.map(|x, y, p| {
            let l = lum(b.at(x, y));
            screen(p, [l, l * lerp(0.9, 0.35, a.k(3)), l * lerp(0.85, 0.12, a.k(3)), 0.0], a.k(2) * 1.5)
        })
    }),
    fx(L, "Glare", "Position X %=0..100:50; Position Y %=0..100:30; Radius=5..100:30; Intensity=0..100:80; Ray count=0..12:6; Ray length=0..100:50; Color#=ffffff", |s, a| {
        let c = cen(s, a, 0);
        let m = s.w.min(s.h) as f32;
        s.map(|x, y, p| {
            let (dx, dy) = (x as f32 - c.0, y as f32 - c.1);
            let d = dx.hypot(dy) / m;
            let mut v = (1.0 - d / a.k(2)).max(0.0).powi(2);
            if a.i(4) > 0 {
                let t = (dy.atan2(dx) * a.n(4) / 2.0).cos().abs().powi(60);
                v += t * (1.0 - d / (a.k(2) + a.k(5))).max(0.0).powi(2) * 0.7;
            }
            screen(p, a.c(6), (v * a.k(3) * 1.2).min(1.0))
        })
    }),
    fx(L, "Anamorphic lens flare", "Intensity=0..100:60; Threshold=0..100:72; Streak length=0..100:55; Warmth=0..100:45; Ghosting=0..100:35", |s, a| {
        let b = bright(s, a.n(1) * 2.55, 14.0);
        let l = line_blur(&b, a.k(2) * s.w as f32, 0.0, 64).blur(0.8);
        let t = [lerp(0.5, 1.0, a.k(3)), 0.75, lerp(1.3, 0.55, a.k(3))];
        let g = b.blur(6.0);
        s.map(|x, y, p| {
            let q = l.at(x, y);
            let h = g.at(s.w - 1 - x, s.h - 1 - y);
            let f = |c: usize| q[c] * t[c] * 5.0 * a.k(0) + h[c] * a.k(4) * 0.6;
            screen(p, [f(0), f(1), f(2), 0.0], 1.0)
        })
    }),
    fx(L, "Star filter", "Threshold=0..100:74; Length=4..80:40; Strength=0..100:58; Rotation=0..360:0; Warmth=0..100:48", |s, a| {
        let b = bright(s, a.n(0) * 2.55, 10.0);
        let k = a.k(4);
        let r = rays(s, &b, a.n(1), a.n(3).to_radians(), 2, a.k(2) * 5.0, [1.0, lerp(1.0, 0.85, k), lerp(1.0, 0.6, k), 0.0]);
        s.map(|x, y, p| screen(p, r.at(x, y), 1.0))
    }),
    fx(L, "Light leak", "Intensity=0..100:50; Color#=ffa032; Position|Top left,Top right,Bottom left,Bottom right,Left,Right=1", |s, a| {
        let c = [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0), (0.0, 0.5), (1.0, 0.5)][a.i(2).clamp(0, 5) as usize];
        s.map(|x, y, p| {
            let (u, v) = (x as f32 / s.w as f32, y as f32 / s.h as f32);
            let d = (u - c.0).hypot((v - c.1) * 0.8) + (noise(u * 3.0, v * 3.0, 8) - 0.5) * 0.35;
            screen(p, a.c(1), (1.0 - d / 0.85).max(0.0).powf(1.4) * a.k(0) * 1.4)
        })
    }),
    fx(L, "Vignette", "Strength=0..1:0.5; Radius=0.05..1:0.75", |s, a| s.map(|x, y, p| mul(p, 1.0 - a.n(0) * smooth(a.n(1) * 0.6, a.n(1) * 0.6 + 0.6, vig(s, x, y))))),
    fx(L, "Old camera flash burn", "Flash strength=0..100:70; Flash radius=20..100:68; Edge burn=0..100:45; Warmth=0..100:35; Grain=0..100:20; Center X=0..100:50; Center Y=0..100:50", |s, a| {
        let c = cen(s, a, 5);
        s.map(|x, y, p| {
            let d = (x as f32 - c.0).hypot(y as f32 - c.1) / (s.w.max(s.h) as f32 * a.k(1) * 0.7);
            let q = screen(p, [255.0, 246.0, 225.0, 0.0], (1.0 - d).max(0.0).powi(2) * a.k(0));
            let q = mul(warm(q, a.k(3) * 0.6), 1.0 - smooth(0.7, 1.6, d) * a.k(2));
            grain(q, x, y, a.n(4) * 0.9)
        })
    }),
    fx(L, "Disposable camera", "Flash=0..100:55; Softness=0..24:8; Grain=0..100:24; Vignette=0..100:34; Warmth=0..100:42", |s, a| {
        let b = s.blur(a.n(1) / 6.0);
        s.map(|x, y, _| {
            let v = vig(s, x, y);
            let q = screen(b.at(x, y), grey(255.0), (1.0 - v * 1.4).max(0.0) * a.k(0) * 0.35);
            grain(mul(warm(contrast(q, 1.12), a.k(4) * 0.5), 1.0 - v.powi(3) * a.k(3)), x, y, a.n(2) * 0.9)
        })
    }),
    fx(L, "Neon edge glow", "Edge strength=0.1..6:2.2; Threshold=0..255:36; Glow radius=0..40:8; Glow intensity=0..250:120; Base dim=0..100:30; Neon color#=00f0ff", |s, a| {
        let e = s.sobel().each(|p| grey(if p[2] < a.n(1) { 0.0 } else { (p[2] * a.n(0) * 0.4).min(255.0) }));
        let g = e.blur(a.n(2) / 1.5);
        let c = a.c(5);
        s.map(|x, y, p| {
            let k = e.at(x, y)[0] / 255.0 + g.at(x, y)[0] / 255.0 * a.k(3) * 1.5;
            add(screen(mul(p, 1.0 - a.k(4)), c, k.min(1.0)), grey(255.0), e.at(x, y)[0] / 255.0 * 0.4)
        })
    }),
    fx(L, "Plasma energy arcs", "Energy=0..100:65; Arc density=0..100:46; Glow=0..100:70; Turbulence=0..100:52; Thickness=0..100:38", |s, a| {
        let m = s.w.max(s.h) as f32;
        let n = 2.0 + a.k(1) * 8.0;
        s.map(|x, y, p| {
            let (u, v) = (x as f32 / m * n, y as f32 / m * n);
            let t = a.k(3) * 1.6;
            let q = noise(u + t * fbm(u * 2.0, v * 2.0, 3, 0.5, 5), v + t * fbm(u * 2.0 + 9.0, v * 2.0, 3, 0.5, 6), 7);
            let d = (q - 0.5).abs();
            let core = (1.0 - d / (0.004 + 0.02 * a.k(4))).max(0.0);
            let halo = (1.0 - d / 0.12).max(0.0).powi(3) * a.k(2);
            screen(screen(p, [70.0, 110.0, 255.0, 0.0], halo * a.k(0) * 1.4), [225.0, 235.0, 255.0, 0.0], core * a.k(0) * 1.5)
        })
    }),
    fx(L, "Nebula starfield", "Intensity=0..100:70; Scale=0..100:80; Hue shift=-180..180:-15; Star density=0..100:55; Star size=0..200:10; Twinkle=0..100:40; Vignette strength=0..100:18", |s, a| {
        let z = 1.0 / (60.0 + a.n(1) * 5.0);
        s.map(|x, y, p| {
            let (u, v) = (x as f32 * z, y as f32 * z);
            let f = fbm(u + fbm(v, u, 3, 0.5, 2), v, 5, 0.5, 3);
            let c = unhsv(0.68 + a.n(2) / 360.0 + f * 0.35, 0.75, smooth(0.3, 0.8, f), 0.0);
            let mut q = screen(p, c, a.k(0));
            let cell = 14.0 + a.n(4) * 0.15;
            if let Some((_, d)) = droplets(s, cell, a.k(3) * 0.35, 21, x as f32, y as f32) {
                let tw = 1.0 - a.k(5) * hash((x as f32 / cell) as i32, (y as f32 / cell) as i32, 6);
                q = screen(q, grey(255.0), (1.0 - d).powi(3) * tw);
            }
            mul(q, 1.0 - vig(s, x, y).powi(2) * a.k(6))
        })
    }),
    fx(L, "Heat haze refraction", "Strength=0..100:45; Frequency=0..100:40; Blur radius=0..200:10; Offset=-200..200:6; Luminance influence=0..100:55", |s, a| {
        let b = s.blur(a.n(2) / 10.0);
        let f = 0.01 + a.k(1) * 0.06;
        s.map(|x, y, p| {
            let k = a.k(0) * 24.0 * lerp(1.0, lum(p) / 128.0, a.k(4));
            let (u, v) = (x as f32 * f, y as f32 * f * 0.5 + a.n(3) * 0.05);
            b.get(x as f32 + (noise(u, v, 1) - 0.5) * k, y as f32 + (noise(u, v, 2) - 0.5) * k)
        })
    }),
    // ---- drawing styles ----
    fx(S, "Edge detect", "", |s, _| s.conv([-1.0, -1.0, -1.0, -1.0, 8.0, -1.0, -1.0, -1.0, -1.0], 1.0, 0.0)),
    fx(S, "Emboss", "", |s, _| s.conv([-1.0, 0.0, -1.0, 0.0, 4.0, 0.0, -1.0, 0.0, -1.0], 1.0, 127.0)),
    fx(S, "Sobel edge", "Strength=0.1..5:1.2; Threshold=0..255:20", |s, a| {
        let e = s.sobel();
        s.map(|x, y, p| {
            let v = e.at(x, y)[2] * a.n(0);
            let v = if v < a.n(1) { 0.0 } else { v };
            [v, v, v, p[3]]
        })
    }),
    fx(S, "Pencil sketch", "Blur radius=1..24:8; Edge strength=0..160:65; Pencil darkness=0..100:70; Paper brightness=40..130:100", |s, a| {
        let b = s.luma().each(|p| grey(255.0 - p[0])).blur(a.n(0) / 1.5);
        let e = s.sobel();
        s.map(|x, y, p| {
            let dodge = (lum(p) * 255.0 / (256.0 - b.at(x, y)[0]).max(1.0)).min(255.0);
            let v = 255.0 - (255.0 - dodge) * (0.5 + a.k(2)) - e.at(x, y)[2] * a.k(1) * 0.35;
            let v = v.max(0.0) * a.k(3) + (hash(x, y, 2) - 0.5) * 8.0;
            [v, v, v, p[3]]
        })
    }),
    fx(S, "Chalk drawing", "Detail=0..100:50; Roughness=0..100:40; Chalk color#=ffffff; Board color#=1e3228", |s, a| {
        let e = s.blur(0.8).sobel();
        s.map(|x, y, p| {
            let v = smooth(20.0, 200.0 - a.n(0) * 1.4, e.at(x, y)[2]) + lum(p) / 255.0 * 0.25;
            let r = 1.0 - a.k(1) * noise(x as f32 * 0.7, y as f32 * 0.7, 4) * 1.2;
            let o = mixp(a.c(3), a.c(2), (v * r.max(0.0)).min(1.0));
            grain([o[0], o[1], o[2], p[3]], x, y, 10.0)
        })
    }),
    fx(S, "Crosshatch", "Line spacing=4..24:8; Line thickness=0.5..4:1.2; Contrast=50..200:120; Layer count=1..6:4", |s, a| {
        let sp = a.n(0);
        let n = a.i(3);
        s.map(|x, y, p| {
            let l = lum(contrast(p, a.k(2))) / 255.0;
            let mut v = 250.0;
            for i in 0..n {
                let (sn, cs) = (PI / 4.0 + i as f32 * PI / 2.0 + (i / 2) as f32 * 0.4).sin_cos();
                let d = (x as f32 * cs + y as f32 * sn).rem_euclid(sp);
                if l < 1.0 - (i + 1) as f32 / (n + 1) as f32 {
                    v -= 215.0 * (a.n(1) - (d - sp / 2.0).abs() + 0.5).clamp(0.0, 1.0);
                }
            }
            let v = v.max(20.0);
            [v, v, v, p[3]]
        })
    }),
    fx(S, "Engraving", "Line spacing=2..20:5; Angle=0..180:45; Max line width=0.5..8:2.5; Line color#=141428; Paper color#=f5f0e6", |s, a| {
        let (sn, cs) = a.n(1).to_radians().sin_cos();
        s.map(|x, y, p| {
            let t = (x as f32 * sn + y as f32 * cs + (lum(p) / 255.0) * 2.0).rem_euclid(a.n(0));
            let w = (1.0 - lum(p) / 255.0) * a.n(2);
            let k = (w / 2.0 - (t - a.n(0) / 2.0).abs() + 0.5).clamp(0.0, 1.0);
            let o = mixp(a.c(4), a.c(3), k);
            [o[0], o[1], o[2], p[3]]
        })
    }),
    fx(S, "Woodcut print", "Threshold=0..100:50; Edge strength=0..100:60; Wood grain=0..100:30; Ink color#=0f0a05; Paper color#=ebe1c8", |s, a| {
        let b = s.blur(1.2);
        let e = b.sobel();
        s.map(|x, y, p| {
            let g = (fbm(x as f32 * 0.01, y as f32 * 0.16, 3, 0.5, 3) - 0.5) * a.k(2) * 150.0;
            let v = lum(b.at(x, y)) + g - e.at(x, y)[2] * a.k(1) * 0.8;
            let o = mixp(a.c(3), a.c(4), smooth(a.n(0) * 2.55 - 8.0, a.n(0) * 2.55 + 8.0, v));
            [o[0], o[1], o[2], p[3]]
        })
    }),
    fx(S, "Blueprint drawing", "Line strength=0..100:75; Detail=0..100:45; Grid intensity=0..100:30; Texture=0..100:25; Glow=0..100:35", |s, a| {
        let e = s.sobel().each(|p| grey(smooth(110.0 - a.n(1), 240.0 - a.n(1), p[2]) * 255.0));
        let g = e.blur(4.0);
        s.map(|x, y, p| {
            let grid = if x % 80 == 0 || y % 80 == 0 { 0.6 } else if x % 16 == 0 || y % 16 == 0 { 0.25 } else { 0.0 } * a.k(2);
            let t = (fbm(x as f32 * 0.03, y as f32 * 0.03, 4, 0.5, 9) - 0.5) * a.k(3) * 60.0;
            let k = (e.at(x, y)[0] / 255.0 * a.k(0) + g.at(x, y)[0] / 255.0 * a.k(4) + grid).min(1.0);
            let o = mixp([18.0 + t, 62.0 + t, 128.0 + t, 0.0], [232.0, 243.0, 255.0, 0.0], k);
            [o[0], o[1], o[2], p[3]]
        })
    }),
    fx(S, "Luminance contour lines", "Levels=2..64:12; Line width=0..200:6; Line strength=0..100:65; Background strength=0..100:20; Threshold=0..255:0; Invert?=0; Line color#=000000", |s, a| {
        let b = s.luma().blur(1.0);
        s.map(|x, y, p| {
            let mut l = b.at(x, y)[0];
            if a.b(5) {
                l = 255.0 - l;
            }
            let grad = (b.at(x + 1, y)[0] - b.at(x - 1, y)[0]).hypot(b.at(x, y + 1)[0] - b.at(x, y - 1)[0]) / 2.0 + 0.05;
            let step = 256.0 / a.n(0);
            let d = ((l + step / 2.0).rem_euclid(step) - step / 2.0).abs() / grad;
            let k = if l < a.n(4) { 0.0 } else { (a.n(1) / 4.0 - d + 0.5).clamp(0.0, 1.0) * a.k(2) };
            mixp(mixp(p, grey(255.0), 1.0 - a.k(3)), a.c(6), k)
        })
    }),
    fx(S, "Cartoon sticker cutout", "Color levels=2..20:8; Edge threshold=5..120:32; Ink strength=0..100:85; Sticker border=0..10:3; Border strength=0..100:90", |s, a| {
        let b = kuwahara(s, 2);
        let e = b.blur(0.7).sobel();
        let n = a.n(0) - 1.0;
        let o = b.map(|x, y, p| {
            let q = saturate(p, 1.25);
            let f = |v: f32| (v / 255.0 * n).round() / n * 255.0;
            let k = smooth(a.n(1) * 2.0, a.n(1) * 4.0, e.at(x, y)[2]) * a.k(2);
            mul([f(q[0]), f(q[1]), f(q[2]), p[3]], 1.0 - k)
        });
        let r = a.i(3);
        if r == 0 {
            return o;
        }
        o.map(|x, y, p| if x < r || y < r || x >= s.w - r || y >= s.h - r { mixp(p, grey(255.0), a.k(4)) } else { p })
    }),
    fx(S, "Oil paint", "Radius=1..6:3; Levels=8..64:24", |s, a| {
        let (r, n) = (a.i(0), a.i(1) as usize);
        s.map(|x, y, p| {
            let mut bins = [[0f32; 4]; 64];
            for j in -r..=r {
                for i in -r..=r {
                    let q = s.at(x + i, y + j);
                    let b = &mut bins[(lum(q).clamp(0.0, 255.0) as usize * n / 256).min(63)];
                    (0..3).for_each(|c| b[c] += q[c]);
                    b[3] += 1.0;
                }
            }
            let m = bins.iter().max_by(|a, b| a[3].total_cmp(&b[3])).unwrap();
            [m[0] / m[3], m[1] / m[3], m[2] / m[3], p[3]]
        })
    }),
    fx(S, "Watercolor / Kuwahara", "Radius=2..10:4; Saturation boost=0..100:20; Detail blend=0..100:18", |s, a| {
        let k = kuwahara(s, a.i(0));
        s.map(|x, y, p| mixp(saturate(k.at(x, y), 1.0 + a.k(1)), p, a.k(2)))
    }),
    fx(S, "Pointillism", "Dot size=2..24:7; Density=10..100:72; Jitter=0..100:65; Color boost=0..100:20; Background mix=0..100:20", |s, a| {
        cell_mosaic(s, a.n(0) * 1.2, a.k(2), 3, |q, d, _, id, x, y| {
            let r = a.n(0) * (0.35 + 0.35 * a.k(1)) * (0.8 + 0.4 * hash(id.0, id.1, 5));
            let paper = mixp([247.0, 243.0, 234.0, q[3]], s.at(x, y), a.k(4));
            mixp(paper, saturate(q, 1.0 + a.k(3) * 2.0), (r - d + 0.5).clamp(0.0, 1.0))
        })
    }),
    fx(S, "Claymation texture", "Chunk size=3..18:8; Smoothness=0..100:55; Relief=0..100:35; Saturation=-100..100:20; Texture grain=0..100:30", |s, a| {
        let b = cell_mosaic(s, a.n(0), 0.9, 2, |q, _, _, _, _, _| q).blur(a.k(1) * a.n(0) * 0.35);
        let e = b.sobel();
        s.map(|x, y, p| {
            let g = e.at(x, y);
            let q = add(saturate(b.at(x, y), 1.0 + a.k(3)), grey(1.0), -(g[0] + g[1]) * a.k(2) * 0.25);
            let n = (noise(x as f32 * 0.35, y as f32 * 0.35, 8) - 0.5) * a.n(4) * 0.5;
            [q[0] + n, q[1] + n, q[2] + n, p[3]]
        })
    }),
    fx(S, "Stained glass", "Tile size=6..120:22; Irregularity=0..100:55; Lead width=0..12:1.8; Lead opacity=0..100:85; Color boost=0..100:20", |s, a| {
        cell_mosaic(s, a.n(0) * 1.4, a.k(1), 4, |q, d, gap, _, _, _| {
            let q = mul(saturate(q, 1.0 + a.k(4) * 2.0), 1.12 - d / a.n(0) * 0.2);
            mixp(q, [18.0, 18.0, 22.0, 0.0], (a.n(2) - gap + 0.5).clamp(0.0, 1.0) * a.k(3))
        })
    }),
    fx(S, "Voronoi mosaic", "Cell count=10..2000:300; Draw edges?=1; Edge thickness=0.5..5:1; Edge color#=000000", |s, a| {
        let size = ((s.w * s.h) as f32 / a.n(0)).sqrt();
        cell_mosaic(s, size, 0.95, 6, |q, _, gap, _, _, _| if a.b(1) { mixp(q, a.c(3), (a.n(2) - gap + 0.5).clamp(0.0, 1.0)) } else { q })
    }),
    fx(S, "Crystalize shards", "Shard size=6..80:22; Jitter=0..100:65; Edge strength=0..100:75; Shine=0..100:30", |s, a| {
        cell_mosaic(s, a.n(0) * 1.3, a.k(1), 7, |q, _, gap, id, _, _| {
            let k = (hash(id.0, id.1, 3) - 0.3) * a.k(3) * 110.0;
            mul(add(q, grey(1.0), k), 1.0 - (1.0 - gap / 2.5).clamp(0.0, 1.0) * a.k(2) * 0.6)
        })
    }),
    fx(S, "Crystal prism", "Facet size=6..96:24; Refraction=0..30:8; Dispersion=0..20:4; Sparkle=0..100:25", |s, a| {
        s.map(|x, y, p| {
            let (_, gap, id, _) = cells(x as f32, y as f32, a.n(0) * 1.3, 0.8, 5);
            let (sn, cs) = (hash(id.0, id.1, 1) * TAU).sin_cos();
            let f = |c: usize, k: f32| s.get(x as f32 + cs * k, y as f32 + sn * k)[c];
            let (r, d) = (a.n(1), a.n(2));
            let hi = if hash(id.0, id.1, 9) > 0.7 { a.k(3) * 90.0 } else { 0.0 } + (1.0 - gap / 1.5).max(0.0) * a.k(3) * 160.0;
            [f(0, r + d) + hi, f(1, r) + hi, f(2, r - d) + hi, p[3]]
        })
    }),
    fx(S, "Pop art grid", "Color 1#=ff3232; Color 2#=32c832; Color 3#=3232ff; Color 4#=ffc832; Color strength=0..100:60", |s, a| {
        let (w, h) = s.size();
        s.map(|x, y, _| {
            let (u, v) = (x as f32 * 2.0, y as f32 * 2.0);
            let i = (u >= w) as usize + 2 * (v >= h) as usize;
            let p = s.get(u % w, v % h);
            let l = (lum(p) / 64.0).round() * 64.0 / 255.0;
            let c = a.c(i);
            mixp(p, if l < 0.5 { mul(c, l * 2.0) } else { mixp(c, grey(255.0), l * 2.0 - 1.0) }, a.k(4))
        })
    }),
    fx(S, "Double exposure", "Blend amount=0..100:62; Offset X=-500..500:22; Offset Y=-500..500:-14; Ghost blur=0..30:8; Highlight bias=0..100:55; Contrast=50..200:112", |s, a| {
        let g = s.blur(a.n(3) / 3.0);
        s.map(|x, y, p| {
            let q = g.at(x - a.i(1), y - a.i(2));
            let k = a.k(0) * lerp(1.0, lum(q) / 200.0, a.k(4));
            contrast(screen(p, q, k), a.k(5))
        })
    }),
    fx(S, "Paper stencil mask", "Threshold=0..255:140; Feather radius=0..200:8; Edge strength=0..100:70; Background dim=0..100:35; Invert mask?=0; Stencil color#=000000dc", |s, a| {
        let m = s.each(|p| grey(if (lum(p) >= a.n(0)) != a.b(4) { 0.0 } else { 255.0 })).blur(a.n(1) / 6.0);
        let e = m.sobel();
        let c = a.c(5);
        s.map(|x, y, p| {
            let k = m.at(x, y)[0] / 255.0;
            let q = mixp(mixp(p, grey(255.0), a.k(3)), c, k * c[3] / 255.0);
            mul(q, 1.0 - (e.at(x, y)[2] / 500.0).min(1.0) * a.k(2) * 0.6)
        })
    }),
    fx(S, "Remove background", "Sensitivity %=0..100:60; Center protection %=0..100:65; Edge feather=0..24:4", remove_background),
    fx(S, "Color splash", "Target hue=0..360:0; Tolerance=1..180:30", |s, a| {
        s.each(|p| {
            let h = hsv(p);
            let d = (h[0] * 360.0 - a.n(0)).rem_euclid(360.0);
            saturate(p, 1.0 - smooth(a.n(1) * 0.8, a.n(1) * 1.2, d.min(360.0 - d)))
        })
    }),
    // ---- pixels and print ----
    fx(S, "Pixelate", "Size=1..200:10", |s, a| {
        let b = s.blocks(a.i(0).max(1));
        s.map(|x, y, _| b.at(x / a.i(0).max(1), y / a.i(0).max(1)))
    }),
    fx(S, "Diamond pixelate", "Size=4..100:16", |s, a| {
        let n = a.n(0);
        let b = s.blur(n / 5.0);
        s.map(|x, y, _| {
            let (u, v) = ((x as f32 + y as f32) / n, (x as f32 - y as f32) / n);
            let (u, v) = ((u.floor() + 0.5) * n, (v.floor() + 0.5) * n);
            b.get((u + v) / 2.0, (u - v) / 2.0)
        })
    }),
    fx(S, "Hexagonal pixelate", "Size=4..100:16", |s, a| {
        let b = s.blur(a.n(0) / 5.0);
        s.map(|x, y, _| {
            let c = hexagon(x as f32, y as f32, a.n(0) / 1.8).0;
            b.get(c.0, c.1)
        })
    }),
    fx(S, "Triangle pixelate", "Size=8..100:24", |s, a| {
        let b = s.blur(a.n(0) / 6.0);
        s.map(|x, y, _| {
            let c = triangle(x as f32, y as f32, a.n(0));
            b.get(c.0, c.1)
        })
    }),
    fx(S, "Mosaic polygon", "Cell size=8..80:24; Shape|Hexagon,Triangle=0; Border width=0..6:1; Border opacity=0..100:45; Randomness=0..100:18", |s, a| {
        let b = s.blur(a.n(0) / 5.0);
        let cell = |x: i32, y: i32| if a.i(1) == 0 { hexagon(x as f32, y as f32, a.n(0) / 1.8).0 } else { triangle(x as f32, y as f32, a.n(0)) };
        s.map(|x, y, _| {
            let c = cell(x, y);
            let n = (a.n(2) / 2.0).ceil() as i32;
            let edge = n > 0 && [(n, 0), (0, n), (-n, 0), (0, -n)].iter().any(|d| {
                let o = cell(x + d.0, y + d.1);
                (o.0 - c.0).abs() + (o.1 - c.1).abs() > 1.0
            });
            let q = add(b.get(c.0, c.1), grey(1.0), (hash(c.0 as i32, c.1 as i32, 2) - 0.5) * a.n(4) * 1.6);
            if edge { mul(q, 1.0 - a.k(3)) } else { q }
        })
    }),
    fx(S, "Palette map", "Color levels=2..32:6", |s, a| {
        let n = a.n(0) - 1.0;
        s.each(|p| {
            let f = |v: f32| (v / 255.0 * n).round() / n * 255.0;
            [f(p[0]), f(p[1]), f(p[2]), p[3]]
        })
    }),
    fx(S, "Color depth", "Bits per channel=1..8:4", |s, a| {
        let n = 2f32.powi(a.i(0)) - 1.0;
        s.each(|p| {
            let f = |v: f32| (v / 255.0 * n).round() / n * 255.0;
            [f(p[0]), f(p[1]), f(p[2]), p[3]]
        })
    }),
    fx(S, "Dithering", "Method|Floyd-Steinberg,Bayer 4x4=0; Palette|1-bit black and white,Web safe 216,RGB 332,4 greys=0; Serpentine?=1; Strength=0..100:100", dither),
    fx(S, "Halftone", "Cell size=3..24:8; Dot softness=0..100:18; Ink strength=0..100:90; Source blend=0..100:20; Angle offset=-45..45:0", |s, a| {
        let b = s.blur(a.n(0) / 4.0);
        s.map(|x, y, p| {
            let q = b.at(x, y);
            let mut o = [255.0, 255.0, 255.0, p[3]];
            for (c, deg) in [(0usize, 15.0f32), (1, 75.0), (2, 0.0)] {
                let (sn, cs) = (deg + a.n(4)).to_radians().sin_cos();
                let (u, v) = (x as f32 * cs + y as f32 * sn, y as f32 * cs - x as f32 * sn);
                let n = a.n(0);
                let d = (u.rem_euclid(n) - n / 2.0).hypot(v.rem_euclid(n) - n / 2.0);
                let r = (1.0 - q[c] / 255.0).max(0.0).sqrt() * n * 0.72;
                let soft = 0.6 + a.k(1) * n * 0.4;
                o[c] -= 255.0 * a.k(2) * smooth(-soft, soft, r - d);
            }
            mixp(o, p, a.k(3))
        })
    }),
    fx(S, "Color halftone", "Dot size=4..30:8", |s, a| {
        let n = a.n(0);
        let b = s.blur(n / 4.0);
        s.map(|x, y, p| {
            let c = (((x as f32 / n).floor() + 0.5) * n, ((y as f32 / n).floor() + 0.5) * n);
            let q = b.get(c.0, c.1);
            let r = (1.0 - lum(q) / 255.0 * 0.45) * n * 0.62;
            let o = mixp([250.0, 248.0, 243.0, p[3]], saturate(q, 1.3), (r - (x as f32 - c.0).hypot(y as f32 - c.1) + 0.5).clamp(0.0, 1.0));
            [o[0], o[1], o[2], p[3]]
        })
    }),
    fx(S, "Dot matrix", "Cell size=3..30:8; Dot scale=0.1..1:0.85; Color?=0; Dot color#=141414; Paper color#=faf5eb", |s, a| {
        let n = a.i(0);
        let b = s.blocks(n);
        s.map(|x, y, p| {
            let q = b.at(x / n, y / n);
            let r = (1.0 - lum(q) / 255.0).sqrt() * n as f32 / 2.0 * a.n(1) * 1.15;
            let d = ((x % n) as f32 + 0.5 - n as f32 / 2.0).hypot((y % n) as f32 + 0.5 - n as f32 / 2.0);
            let o = mixp(a.c(4), if a.b(2) { q } else { a.c(3) }, (r - d + 0.5).clamp(0.0, 1.0));
            [o[0], o[1], o[2], p[3]]
        })
    }),
    fx(S, "ASCII art", "Cell size=4..24:8; Contrast=50..200:110; Character set$=@%#*+=-:. ; Invert?=0; Dark background?=1; Use source color?=1", |s, a| {
        let set = a.t(2);
        let n = set.chars().count().max(1);
        let dark = a.b(4);
        let bg = if dark { [12.0, 12.0, 14.0, 255.0] } else { grey(250.0) };
        text_cells(s, a.i(0), set, |p, l, _, _| {
            let mut l = ((l - 0.5) * a.k(1) + 0.5).clamp(0.0, 0.999);
            if dark != a.b(3) {
                l = 0.999 - l;
            }
            let c = if a.b(5) { [p[0] / 255.0, p[1] / 255.0, p[2] / 255.0, p[3] / 255.0] } else if dark { [0.95, 0.95, 0.95, 1.0] } else { [0.08, 0.08, 0.08, 1.0] };
            Some(((l * n as f32) as usize, c))
        })
        .each(|p| over(p, bg))
    }),
    fx(S, "Matrix digital rain", "Cell size=6..24:12; Density=0..100:85; Trail length=3..50:12; Glow amount=0..100:40; Source blend=0..100:22; Rain offset=0..100:0; Luminance influence=0..100:65; Character set$=01<>[]{}*+-/\\=#$%&", |s, a| {
        let t = text_cells(s, a.i(0), a.t(7), |_, l, x, y| {
            if hash(x, 0, 1) > a.k(1) {
                return None;
            }
            let len = a.n(2) * (0.6 + 0.8 * hash(x, 2, 1));
            let d = ((hash(x, 1, 1) + a.k(5)) * 97.0 - y as f32).rem_euclid(len * 1.5);
            let v = (1.0 - d / len).max(0.0) * lerp(1.0, l * 1.6, a.k(6));
            let c = if d < 1.0 { [0.8, 1.0, 0.85, 1.0] } else { [0.05, 0.95, 0.3, v.min(1.0)] };
            (v > 0.02).then_some(((hash(x, y, 8) * 64.0) as usize, c))
        });
        let g = t.each(|p| [p[0] * p[3] / 255.0, p[1] * p[3] / 255.0, p[2] * p[3] / 255.0, 255.0]).blur(a.n(0) / 2.5);
        s.map(|x, y, p| {
            let o = screen(over(t.at(x, y), mul(p, a.k(4))), g.at(x, y), a.k(3) * 2.0);
            [o[0], o[1], o[2], p[3]]
        })
    }),
    fx(S, "Embroidery", "Stitch size=4..40:10; Color count=2..64:16; Show grid?=1; Fabric color#=f0ebdc", |s, a| {
        let n = a.i(0);
        let b = s.blocks(n);
        let lv = (a.n(1).powf(1.0 / 3.0)).max(1.0).round();
        s.map(|x, y, p| {
            let q = b.at(x / n, y / n);
            let f = |v: f32| (v / 255.0 * lv).round() / lv * 255.0;
            let (u, v) = ((x % n) as f32 / n as f32 - 0.5, (y % n) as f32 / n as f32 - 0.5);
            let d = (u - v).abs().min((u + v).abs());
            let k = smooth(0.2, 0.12, d);
            let fabric = mul(a.c(3), if a.b(2) && (x % n == 0 || y % n == 0) { 0.82 } else { 1.0 - hash(x, y, 1) * 0.06 });
            let o = mixp(fabric, mul([f(q[0]), f(q[1]), f(q[2]), 0.0], 1.12 - d * 2.4), k);
            [o[0], o[1], o[2], p[3]]
        })
    }),
    fx(S, "Riso print", "Ink strength=0..100:70; Paper fade=0..100:25; Offset=-200..200:3; Dot scale=0..100:18; Ink noise=0..100:35; Ink color A#=dc4646; Ink color B#=46c8d2", |s, a| {
        let n = 3.0 + a.n(3) / 8.0;
        s.map(|x, y, p| {
            let dot = |v: f32, deg: f32| {
                let (sn, cs) = deg.to_radians().sin_cos();
                let t = ((x as f32 * cs + y as f32 * sn) / n * TAU).sin() * ((y as f32 * cs - x as f32 * sn) / n * TAU).sin();
                smooth(-0.35, 0.35, v - 0.5 + t * 0.42)
            };
            let q = s.at(x - a.i(2), y - a.i(2));
            let nz = 1.0 - a.k(4) * hash(x, y, 7) * 0.7;
            let ka = dot(1.0 - lum(p) / 255.0, 20.0) * a.k(0) * nz;
            let kb = dot(1.0 - (q[0] * 0.7 + q[2] * 0.3) / 255.0, 65.0) * a.k(0) * nz;
            let paper = mixp([250.0, 246.0, 236.0, 0.0], p, 0.0);
            let m = |o: Px, c: Px, k: f32| [0, 1, 2, 3].map(|i| if i == 3 { p[3] } else { o[i] * lerp(1.0, c[i] / 255.0, k) });
            mixp(m(m(paper, a.c(5), ka), a.c(6), kb), paper, a.k(1) * 0.6)
        })
    }),
    fx(S, "Cyanotype", "Contrast=50..200:118; Paper texture=0..100:34; Stain=0..100:28; Grain=0..100:12; Vignette=0..100:20", |s, a| {
        s.map(|x, y, p| {
            let l = lum(contrast(p, a.k(0))) / 255.0;
            let t = (fbm(x as f32 * 0.2, y as f32 * 0.2, 3, 0.6, 3) - 0.5) * a.k(1) * 0.25;
            let st = smooth(0.55, 0.8, fbm(x as f32 * 0.006, y as f32 * 0.006, 4, 0.5, 5)) * a.k(2) * 0.35;
            let l = (l + t - st).clamp(0.0, 1.0);
            let o = if l < 0.5 { mixp([8.0, 30.0, 66.0, 0.0], [44.0, 104.0, 156.0, 0.0], l * 2.0) } else { mixp([44.0, 104.0, 156.0, 0.0], [240.0, 245.0, 244.0, 0.0], l * 2.0 - 1.0) };
            let o = grain(mul(o, 1.0 - vig(s, x, y).powi(3) * a.k(4)), x, y, a.n(3) * 0.8);
            [o[0], o[1], o[2], p[3]]
        })
    }),
    fx(S, "Wet plate collodion", "Contrast=50..200:132; Plate stains=0..100:34; Scratches=0..100:24; Silvering=0..100:36; Vignette=0..100:58", |s, a| {
        s.map(|x, y, p| {
            // The plate is almost blind to red.
            let l = p[2] * 0.6 + p[1] * 0.35 + p[0] * 0.05;
            let mut v = (l - 127.5) * a.k(0) + 122.0;
            v -= smooth(0.55, 0.75, fbm(x as f32 * 0.008, y as f32 * 0.008, 5, 0.55, 3)) * a.k(1) * 90.0;
            if hash(x / 2, 0, 4) > 0.996 - a.k(2) * 0.01 && noise(x as f32, y as f32 * 0.01, 6) > 0.5 {
                v += 70.0;
            }
            v = lerp(v, v * v / 200.0, a.k(3) * 0.5) * (1.0 - vig(s, x, y).powf(2.5) * a.k(4));
            [v * 1.03, v * 0.97, v * 0.86, p[3]]
        })
    }),
    fx(S, "Vintage print damage", "Sepia amount=0..100:65; Fade amount=0..100:30; Grain amount=0..100:25; Scratch amount=0..100:25; Dust amount=0..100:20", |s, a| {
        s.map(|x, y, p| {
            let mut q = mixp(p, super::adjust::sepia(p), a.k(0));
            q = mixp(q, [214.0, 200.0, 176.0, 0.0], a.k(1) * 0.5);
            if hash(x, 0, 14) > 1.0 - a.k(3) * 0.012 && noise(0.0, y as f32 * 0.01 + x as f32, 3) > 0.45 {
                q = mixp(q, grey(238.0), 0.6);
            }
            if droplets(s, 26.0, a.k(4) * 0.1, 31, x as f32 * 2.0, y as f32 * 2.0).is_some() {
                q = mixp(q, grey(235.0), 0.75);
            }
            grain(q, x, y, a.n(2) * 1.1)
        })
    }),
    fx(S, "Retro sunset", "Strength=0..100:50; Horizontal lines?=1", |s, a| {
        s.map(|x, y, p| {
            let _ = x;
            let v = y as f32 / s.h as f32;
            let c = if v < 0.5 { mixp([64.0, 20.0, 120.0, 0.0], [240.0, 60.0, 130.0, 0.0], v * 2.0) } else { mixp([240.0, 60.0, 130.0, 0.0], [255.0, 190.0, 70.0, 0.0], v * 2.0 - 1.0) };
            let l = lum(p) / 255.0;
            let q = mixp(p, if l < 0.5 { mul(c, l * 2.0) } else { mixp(c, grey(255.0), l * 2.0 - 1.0) }, a.k(0));
            let gap = 12;
            if a.b(1) && v > 0.5 && (y % gap) as f32 <= (v - 0.5) * 10.0 { mul(q, 1.0 - a.k(0) * 0.55) } else { q }
        })
    }),
    fx(S, "Radial rainbow", "Strength=0..100:50; Rotations=1..5:1", |s, a| {
        s.map(|x, y, p| {
            let t = (y as f32 - s.h as f32 / 2.0).atan2(x as f32 - s.w as f32 / 2.0) / TAU;
            screen(p, unhsv(t * a.n(1), 0.9, 1.0, 0.0), a.k(0) * 0.8)
        })
    }),
    fx(S, "Heat map", "", |s, _| s.each(|p| {
        let c = heat(lum(p) / 255.0);
        [c[0], c[1], c[2], p[3]]
    })),
    fx(S, "Thermal vision", "Levels=3..16:8; Contrast=50..200:135; Glow=0..100:28; Blend=0..100:100; Invert?=0", |s, a| {
        let b = s.blur(4.0);
        let n = a.n(0) - 1.0;
        s.map(|x, y, p| {
            let mut l = (lum(contrast(mixp(p, b.at(x, y), a.k(2)), a.k(1))) / 255.0).clamp(0.0, 1.0);
            if a.b(4) {
                l = 1.0 - l;
            }
            mixp(p, heat((l * n).round() / n), a.k(3))
        })
    }),
    fx(S, "Night vision", "Intensity=0..100:78; Glow=0..100:42; Noise=0..100:18; Vignette=0..100:45; Scanlines=0..100:35", |s, a| {
        let b = s.blur(5.0);
        s.map(|x, y, p| {
            let l = (lum(p) + lum(b.at(x, y)) * a.k(1)) * 1.15 + (hash(x, y, 6) - 0.5) * a.n(2) * 2.0;
            let l = l * scan(y, a.k(4) * 0.5, 4) * (1.0 - vig(s, x, y).powi(2) * a.k(3));
            mixp(p, [l * 0.18, l * 1.05, l * 0.28, 0.0], a.k(0))
        })
    }),
    fx(S, "X-ray scan", "Contrast=0..100:70; Glow=0..100:60; Edge boost=0..100:68; Scanlines=0..100:40; Noise=0..100:14", |s, a| {
        let e = s.sobel();
        let g = e.each(|p| grey(p[2].min(255.0))).blur(5.0);
        s.map(|x, y, p| {
            let l = lum(contrast([255.0 - p[0], 255.0 - p[1], 255.0 - p[2], 0.0], 1.0 + a.k(0)));
            let v = l * 0.7 + e.at(x, y)[2] * a.k(2) * 0.5 + g.at(x, y)[0] * a.k(1);
            let v = v * scan(y, a.k(3) * 0.4, 4) + (hash(x, y, 2) - 0.5) * a.n(4);
            [v * 0.72, v * 0.92, v * 1.06, p[3]]
        })
    }),
    fx(S, "Infrared false color", "Intensity=0..100:68; Foliage shift=0..100:78; Sky darkening=0..100:44; Glow=0..100:20; Contrast=50..200:118", |s, a| {
        let b = s.blur(6.0);
        s.map(|x, y, p| {
            let green = ((p[1] - p[0].max(p[2])) / 80.0).clamp(0.0, 1.0);
            let sky = ((p[2] - p[0].max(p[1])) / 80.0).clamp(0.0, 1.0);
            let mut q = mixp(p, [250.0, 120.0 + p[1] * 0.3, 160.0 + p[2] * 0.3, 0.0], green * a.k(1));
            q = mul(q, 1.0 - sky * a.k(2));
            mixp(p, contrast(screen(q, b.at(x, y), a.k(3) * 0.5), a.k(4)), a.k(0))
        })
    }),
    // ---- glitch and screens ----
    fx(G, "RGB split", "Offset red X=-100..100:-5; Offset red Y=-100..100:0; Offset green X=-100..100:0; Offset green Y=-100..100:0; Offset blue X=-100..100:5; Offset blue Y=-100..100:0", |s, a| {
        split(s, (a.n(0), a.n(1)), (a.n(2), a.n(3)), (a.n(4), a.n(5)))
    }),
    fx(G, "Chromatic aberration", "Amount=0..40:8; Edge start=0..0.95:0.2; Strength=0..100:75", |s, a| {
        let c = (s.w as f32 / 2.0, s.h as f32 / 2.0);
        s.map(|x, y, p| {
            let (dx, dy) = (x as f32 - c.0, y as f32 - c.1);
            let d = dx.hypot(dy).max(1.0);
            let k = smooth(a.n(1), 1.0, vig(s, x, y)) * a.n(0) / d;
            let f = |m: f32, c: usize| s.get(x as f32 + dx * k * m, y as f32 + dy * k * m)[c];
            mixp(p, [f(-1.0, 0), p[1], f(1.0, 2), 0.0], a.k(2))
        })
    }),
    fx(G, "Anaglyph 3D", "Mode|Red-cyan,Amber-blue,Green-magenta=0; Separation X=-100..100:10; Separation Y=-100..100:0; Ghost reduction=0..100:45", |s, a| {
        let m: [f32; 3] = [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]][a.i(0).clamp(0, 2) as usize];
        s.map(|x, y, p| {
            let (l, r) = (s.at(x + a.i(1) / 2, y + a.i(2) / 2), s.at(x - a.i(1) / 2, y - a.i(2) / 2));
            let (l, r) = (saturate(l, 1.0 - a.k(3)), saturate(r, 1.0 - a.k(3) * 0.5));
            let f = |c: usize| l[c] * m[c] + r[c] * (1.0 - m[c]);
            [f(0), f(1), f(2), p[3]]
        })
    }),
    fx(G, "Glitch shift", "Intensity=1..100:30; Band count=2..50:12", |s, a| {
        let n = (s.h / a.i(1)).max(1);
        s.map(|x, y, _| {
            let b = y / n;
            let d = if hash(b, 0, 3) > 0.45 { (hash(b, 1, 3) - 0.5) * a.n(0) * 2.0 } else { 0.0 } as i32;
            let q = s.at((x + d).rem_euclid(s.w), y);
            [s.at((x + d + a.i(0) / 6).rem_euclid(s.w), y)[0], q[1], s.at((x + d - a.i(0) / 6).rem_euclid(s.w), y)[2], q[3]]
        })
    }),
    fx(G, "Block glitch / Databending", "Block count=1..240:36; Min block width=4..400:24; Max block width=4..900:200; Min block height=2..200:6; Max block height=2..500:50; Max displacement=0..500:50; Channel shift=0..64:4; Noise amount=0..100:10", |s, a| {
        let mut r = Rng(17);
        let mut o = s.clone();
        for _ in 0..a.i(0) {
            let (w, h) = (r.r(a.n(1), a.n(2).max(a.n(1))) as i32, r.r(a.n(3), a.n(4).max(a.n(3))) as i32);
            let (x0, y0) = (r.r(-(w as f32) / 2.0, s.w as f32) as i32, r.r(0.0, s.h as f32) as i32);
            let (d, dy) = (r.r(-a.n(5), a.n(5)) as i32, r.r(-a.n(5), a.n(5)) as i32 / 6);
            let noisy = r.f() < 0.4;
            for y in y0..(y0 + h).min(s.h) {
                for x in x0.max(0)..(x0 + w).min(s.w) {
                    let g = |c: i32| s.at(x + d + c * a.i(6), y + dy);
                    let k = if noisy { (hash(x, y, 5) - 0.5) * a.n(7) * 3.0 } else { 0.0 };
                    o.p[(y * s.w + x) as usize] = [g(1)[0] + k, g(0)[1] + k, g(-1)[2] + k, g(0)[3]];
                }
            }
        }
        o
    }),
    fx(G, "Datamosh smear", "Direction|Horizontal,Vertical=0; Smear amount=0..100:58; Corruption=0..100:36; Block size=4..64:12; Drift=-100..100:24; Channel split=0..100:25", |s, a| {
        let n = a.i(3);
        let v = a.i(0) == 1;
        s.map(|x, y, p| {
            let (bx, by) = (x / n, y / n);
            if noise(bx as f32 * 0.22, by as f32 * 0.22, 4) > 0.35 + a.k(1) * 0.5 {
                return p;
            }
            let along = if v { y } else { x };
            let hold = (along - along % (n + (a.k(1) * 220.0 * hash(if v { bx } else { by }, 1, 8)) as i32).max(1)) as f32;
            let c = if hash(bx, by, 2) < a.k(2) { hash(bx, by, 3) * n as f32 * 3.0 } else { 0.0 } + a.k(4) * n as f32;
            let f = |k: f32, i: usize| if v { s.get(x as f32 + k, hold + c)[i] } else { s.get(hold + c, y as f32 + k)[i] };
            let sp = a.k(5) * 12.0;
            [f(-sp, 0), f(0.0, 1), f(sp, 2), p[3]]
        })
    }),
    fx(G, "Pixel sorting", "Direction|Horizontal,Vertical=1; Metric|Brightness,Hue=0; Threshold low=0..100:12; Threshold high=0..100:85; Min span length=2..256:8; Max span length=2..512:120; Sort probability=0..100:85", pixel_sort),
    fx(G, "Slice", "Min height=1..100:10; Max height=1..200:100; Min shift=0..100:0; Max shift=0..100:10", |s, a| {
        let mut r = Rng(5);
        let mut rows = vec![0; s.h as usize];
        let mut y = 0;
        while y < s.h {
            let h = r.r(a.n(0), a.n(1).max(a.n(0)) + 0.99) as i32;
            let d = r.r(a.n(2), a.n(3).max(a.n(2)) + 0.99) as i32 * if r.f() < 0.5 { -1 } else { 1 };
            (y..(y + h.max(1)).min(s.h)).for_each(|i| rows[i as usize] = d);
            y += h.max(1);
        }
        s.map(|x, y, _| s.at0(x - rows[y as usize], y))
    }),
    fx(G, "Ghost trail", "Copies=1..8:3; Offset X=-50..50:15; Offset Y=-50..50:5; Fade=10..90:50", |s, a| {
        s.map(|x, y, p| {
            let mut o = p;
            for i in (1..=a.i(0)).rev() {
                let q = s.at(x - a.i(1) * i, y - a.i(2) * i);
                o = mixp(o, q, (1.0 - a.k(3)).powi(i) * 0.6);
            }
            o
        })
    }),
    fx(G, "CRT", "Scanline strength=0..100:35; RGB shift=0..8:1; Noise amount=0..100:8; Vignette strength=0..100:18", |s, a| {
        split(s, (a.n(1), 0.0), (0.0, 0.0), (-a.n(1), 0.0)).map(|x, y, p| {
            let k = scan(y, a.k(0), 3.max(2)) * (1.0 - vig(s, x, y).powi(2) * a.k(3));
            let m = [0, 1, 2].map(|c| if x % 3 == c { 1.06 } else { 0.96 });
            grain([p[0] * k * m[0], p[1] * k * m[1], p[2] * k * m[2], p[3]], x, y, a.n(2))
        })
    }),
    fx(G, "Scanlines", "Line spacing=2..20:4; Opacity=0..100:50", |s, a| s.map(|_, y, p| mul(p, scan(y, a.k(1), a.i(0).max(2))))),
    fx(G, "TV static", "Amount=0..100:40", |s, a| s.map(|x, y, p| mixp(p, grey(hash(x, y, 12) * 255.0), a.k(0)))),
    fx(G, "VHS tape damage", "Distortion=0..100:55; Noise=0..100:28; Color bleed=0..100:30; Tracking=0..100:24; Scanlines=0..100:48", |s, a| {
        let c = line_blur(s, a.k(2) * 40.0 + 1.0, 0.0, 12);
        s.map(|x, y, p| {
            let v = y as f32 / s.h as f32;
            let tear = smooth(0.06, 0.0, (v - 0.86).abs()) * a.k(3) * 90.0;
            let d = (noise(3.0, y as f32 * 0.05, 2) - 0.5) * a.k(0) * 26.0 + (hash(0, y, 3) - 0.5) * (a.k(0) * 4.0 + tear);
            let q = s.get(x as f32 + d, y as f32);
            let b = c.get(x as f32 + d + a.k(2) * 8.0, y as f32);
            let l = lum(q) - lum(b);
            let mut o = [b[0] + l, b[1] + l, b[2] + l, p[3]];
            if hash(y, x / 24, 5) > 1.0 - a.k(1) * 0.03 - tear * 0.002 {
                o = grey(225.0);
                o[3] = p[3];
            }
            mul(grain(o, x, y, a.n(1) * 0.8), scan(y, a.k(4) * 0.4, 4))
        })
    }),
    fx(G, "JPEG artifact", "Compression=0..100:62; Block size=4..32:8; Chroma bleed=0..100:45; Ringing=0..100:28", |s, a| {
        let n = a.i(1);
        let b = s.blocks(n);
        let e = s.sobel();
        let q = 4.0 + a.k(0) * 44.0;
        s.map(|x, y, p| {
            let m = b.at(x / n, y / n);
            let (l, ml) = (lum(p), lum(m));
            let d = ((l - ml) / q).round() * q;
            let ring = ((x % n) as f32 * PI / 2.0).cos() * a.k(3) * (e.at(x, y)[2] / 6.0).min(26.0);
            let k = 0.4 + a.k(2) * 0.6;
            let f = |c: usize| {
                let ch = lerp(p[c] - l, m[c] - ml, k);
                ml + d + ring + (ch / 8.0).round() * 8.0
            };
            mixp(p, [f(0), f(1), f(2), 0.0], (a.k(0) * 1.6).min(1.0))
        })
    }),
    fx(G, "Hologram scan", "Scanline strength=0..100:45; Glitch amount=0..100:25; Chroma shift=0..12:2; Glow amount=0..100:30", |s, a| {
        let g = s.blur(6.0);
        s.map(|x, y, p| {
            let d = if hash(y / 6, 0, 2) > 1.0 - a.k(1) * 0.4 { (hash(y / 6, 1, 2) - 0.5) * 40.0 * a.k(1) } else { 0.0 } as i32;
            let f = |o: i32| lum(s.at(x + d + o, y));
            let l = [f(-a.i(2)) * 0.35, f(0) * 0.95 + 14.0, f(a.i(2)) * 1.1 + 24.0, p[3]];
            mul(screen(l, [0.0, lum(g.at(x, y)), lum(g.at(x, y)), 0.0], a.k(3)), scan(y, a.k(0) * 0.6, 4))
        })
    }),
    fx(G, "Wind streaks", "Streak length=5..100:30; Brightness threshold=100..254:200; Opacity=0..100:40; Direction|Left,Right=1", |s, a| {
        let d = if a.i(3) == 1 { -1 } else { 1 };
        s.map(|x, y, p| {
            let mut o = p;
            let len = (a.n(0) * (0.4 + 0.6 * hash(0, y, 3))) as i32;
            for i in 1..len {
                let q = s.at(x + d * i, y);
                if lum(q) > a.n(1) {
                    o = screen(o, q, a.k(2) * (1.0 - i as f32 / len as f32));
                    break;
                }
            }
            o
        })
    }),
    // ---- texture, glass, weather ----
    fx(X, "Add noise", "Amount=0..100:8", |s, a| {
        s.map(|x, y, p| {
            let f = |c: usize| p[c] + (hash(x, y, c as u32) - 0.5) * a.n(0) * 5.1;
            [f(0), f(1), f(2), p[3]]
        })
    }),
    fx(X, "Film grain", "Amount=1..100:30; Monochrome?=1", |s, a| {
        s.map(|x, y, p| {
            let l = lum(p) / 255.0;
            let k = a.n(0) * 1.6 * (1.0 - (2.0 * l - 1.0).abs() * 0.5);
            let f = |c: usize| p[c] + (hash(x, y, if a.b(1) { 1 } else { c as u32 }) + hash(x, y, if a.b(1) { 9 } else { 9 + c as u32 }) - 1.0) * k;
            [f(0), f(1), f(2), p[3]]
        })
    }),
    fx(X, "Perlin noise", "Scale=1..500:64; Octaves=1..8:4; Persistence=0..1:0.5; Strength=0..100:50; Monochrome?=1", |s, a| {
        s.map(|x, y, p| {
            let f = |c: u32| fbm(x as f32 / a.n(0), y as f32 / a.n(0), a.i(1), a.n(2), 1 + if a.b(4) { 0 } else { c * 20 }) * 255.0;
            mixp(p, [f(0), f(1), f(2), 0.0], a.k(3))
        })
    }),
    fx(X, "Clouds", "Coverage=0..100:55; Scale=0..100:72; Height bias=0..100:62; Softness=0..100:64; Sunlight=0..100:38", |s, a| {
        let z = 1.0 / (40.0 + a.n(1) * 4.0);
        s.map(|x, y, p| {
            let (u, v) = (x as f32 * z, y as f32 * z * 1.6);
            let f = fbm(u, v, 6, 0.55, 3) - (y as f32 / s.h as f32) * a.k(2) * 0.35;
            let t = 0.75 - a.k(0) * 0.6;
            let k = smooth(t, t + 0.05 + a.k(3) * 0.35, f);
            let li = fbm(u - 0.12, v - 0.18, 5, 0.55, 3);
            let c = 205.0 + 50.0 * a.k(4) + (f - li) * 160.0;
            mixp(p, [c, c, (c + 6.0).min(255.0), 0.0], k * 0.95)
        })
    }),
    fx(X, "Smoke overlay", "Density=0..100:42; Scale=0..100:68; Drift=-100..100:18; Softness=0..100:55; Contrast=0..100:48", |s, a| {
        let z = 1.0 / (30.0 + a.n(1) * 3.0);
        s.map(|x, y, p| {
            let (u, v) = (x as f32 * z + y as f32 * z * a.k(2), y as f32 * z);
            let f = fbm(u + fbm(u, v, 4, 0.5, 7), v + fbm(v, u, 4, 0.5, 8) * 1.4, 5, 0.5, 9);
            let w = 0.08 + a.k(3) * 0.35;
            screen(p, [205.0, 208.0, 214.0, 0.0], smooth(0.52 - w + a.k(4) * 0.1, 0.52 + w, f) * a.k(0) * 1.4)
        })
    }),
    fx(X, "Snowfall + depth fog", "Snow amount=0..100:55; Flake size=1..14:5; Wind=-100..100:20; Fog amount=0..100:40; Fog height=10..100:65", |s, a| {
        s.map(|x, y, p| {
            let v = y as f32 / s.h as f32;
            let mut q = mixp(p, [222.0, 230.0, 240.0, 0.0], smooth(1.0 - a.k(4), 1.0, v) * a.k(3) * (0.7 + 0.5 * fbm(x as f32 * 0.006, y as f32 * 0.01, 3, 0.5, 2)));
            for l in 0..3 {
                let size = a.n(1) * (0.5 + l as f32 * 0.4) * 5.0;
                let wx = x as f32 + y as f32 * a.k(2) * 0.6;
                if let Some((_, d)) = droplets(s, size, a.k(0) * 0.45, 50 + l * 7, wx, y as f32) {
                    q = mixp(q, grey(255.0), (1.0 - d * d) * (0.55 + 0.2 * l as f32));
                }
            }
            q
        })
    }),
    fx(X, "Rainy window", "Distortion=0..30:8; Streak density=0..100:45; Mist amount=0..100:25; Droplet amount=0..100:35", |s, a| {
        let b = s.blur(3.0 + a.k(2) * 5.0);
        s.map(|x, y, p| {
            let mut q = mixp(mixp(p, b.at(x, y), 0.35 + a.k(2)), [205.0, 214.0, 222.0, 0.0], a.k(2) * 0.3);
            for (size, seed) in [(20.0, 3), (46.0, 13)] {
                if let Some((d, l)) = droplets(s, size, a.k(3) * 0.8, seed, x as f32, y as f32) {
                    q = add(s.get(x as f32 - d.0 * a.n(0) * 2.0, y as f32 - d.1 * a.n(0) * 2.0), grey(1.0), (1.0 - (d.0 + 0.4).hypot(d.1 + 0.4)).max(0.0) * 90.0 - l.powi(4) * 40.0);
                }
            }
            let k = drip(x, y as f32, s.h as f32, 26, a.k(1), 0.9, 5);
            if k > 0.0 { add(s.get(x as f32 + (0.5 - k) * a.n(0) * 2.0, y as f32 - a.n(0)), grey(1.0), k * 22.0) } else { q }
        })
    }),
    fx(X, "Frosted glass", "Radius=1..20:5", |s, a| {
        s.map(|x, y, _| s.at(x + ((hash(x, y, 1) - 0.5) * 2.0 * a.n(0)) as i32, y + ((hash(x, y, 2) - 0.5) * 2.0 * a.n(0)) as i32))
    }),
    fx(X, "Frosted glass + ice edges", "Distortion=0..30:10; Blur=0..100:35; Edge threshold=1..120:28; Ice strength=0..100:75; Tint=0..100:35", |s, a| {
        let b = s.blur(a.n(1) / 10.0);
        let e = s.sobel();
        s.map(|x, y, _| {
            let k = a.n(0) * 2.0;
            let q = b.get(x as f32 + (noise(x as f32 * 0.2, y as f32 * 0.2, 1) - 0.5) * k, y as f32 + (noise(x as f32 * 0.2, y as f32 * 0.2, 2) - 0.5) * k);
            let i = smooth(a.n(2) * 2.0, a.n(2) * 6.0, e.at(x, y)[2]) * a.k(3) * (0.6 + 0.8 * hash(x / 2, y / 2, 5));
            screen(mixp(q, [188.0, 218.0, 245.0, 0.0], a.k(4) * 0.6), [225.0, 242.0, 255.0, 0.0], i.min(1.0))
        })
    }),
    fx(X, "Etched glass", "Frost=0..100:48; Engrave=0..100:68; Refraction=0..100:18; Highlight=0..100:42; Background fade=0..100:38", |s, a| {
        let b = s.blur(0.5 + a.k(0) * 7.0);
        let e = s.blur(1.0).sobel();
        s.map(|x, y, _| {
            let g = e.at(x, y);
            let q = b.get(x as f32 + g[0] * a.k(2) * 0.08, y as f32 + g[1] * a.k(2) * 0.08);
            let q = mixp(q, [214.0, 224.0, 230.0, 0.0], a.k(4) * 0.8);
            let r = (g[0] + g[1]) * 0.2;
            add(q, grey(1.0), -r * a.k(1) + (g[2] / 4.0).min(80.0) * a.k(3) + (hash(x, y, 3) - 0.5) * a.k(0) * 14.0)
        })
    }),
    fx(X, "Liquid glass", "Distortion=0..35:9; Refraction=0..100:45; Chroma shift=0..8:1; Gloss=0..100:40; Flow scale=40..220:100", |s, a| {
        let z = 1.0 / (a.n(4) * 0.8);
        let h = move |x: f32, y: f32| fbm(x * z, y * z, 3, 0.5, 3);
        s.map(|x, y, p| {
            let (x, y) = (x as f32, y as f32);
            let (gx, gy) = ((h(x + 2.0, y) - h(x - 2.0, y)) * a.n(4) * 0.4, (h(x, y + 2.0) - h(x, y - 2.0)) * a.n(4) * 0.4);
            let k = a.n(0) * (0.6 + a.k(1) * 1.6);
            let f = |o: f32, c: usize| s.get(x + gx * k + o, y + gy * k)[c];
            let hi = (gx * 0.7 + gy * 0.7).max(0.0).powi(2) * a.k(3) * 160.0;
            [f(-a.n(2), 0) + hi, f(0.0, 1) + hi, f(a.n(2), 2) + hi, p[3]]
        })
    }),
    fx(X, "Liquid mercury", "Reflection=0..100:78; Ripple=0..100:42; Shine=0..100:82; Fluidity=0..100:55; Depth=0..100:65", |s, a| {
        let b = s.luma().blur(1.0 + a.k(3) * 5.0);
        s.map(|x, y, p| {
            let g = |dx: i32, dy: i32| b.at(x + dx, y + dy)[0] + noise((x + dx) as f32 * 0.03, (y + dy) as f32 * 0.03, 4) * a.k(1) * 120.0;
            let (gx, gy) = ((g(2, 0) - g(-2, 0)) * 0.05 * (0.4 + a.k(4)), (g(0, 2) - g(0, -2)) * 0.05 * (0.4 + a.k(4)));
            let n = 1.0 / (1.0 + gx * gx + gy * gy).sqrt();
            let env = ((gy * n * 2.2 + n * 1.4) * PI).sin() * 0.5 + 0.5;
            let spec = ((-gx * 0.5 - gy * 0.6) * n + n * 0.62).max(0.0).powi(18) * a.k(2) * 255.0;
            let v = lerp(b.at(x, y)[0], env * 215.0 + 20.0, a.k(0)) + spec;
            [v * 0.96, v * 0.98, v * 1.03, p[3]]
        })
    }),
    fx(X, "Oil slick interference", "Intensity=0..100:58; Scale=0..100:70; Darkness=0..100:45; Gloss=0..100:60; Shift=0..360:0", |s, a| {
        let z = 1.0 / (40.0 + a.n(1) * 4.0);
        s.map(|x, y, p| {
            let f = fbm(x as f32 * z + fbm(y as f32 * z, 0.0, 3, 0.5, 2), y as f32 * z, 5, 0.5, 4);
            let c = unhsv(f * 3.0 + a.n(4) / 360.0, 0.75, 1.0, 0.0);
            let q = screen(mul(p, 1.0 - a.k(2) * 0.6), c, a.k(0) * 0.65);
            add(q, grey(1.0), ((f * 9.0).sin()).max(0.0).powi(8) * a.k(3) * 70.0)
        })
    }),
    fx(X, "Holographic foil shimmer", "Intensity=0..100:65; Scale=40..300:120; Shift=0..360:0; Specular=0..100:45; Grain=0..100:20", |s, a| {
        s.map(|x, y, p| {
            let t = (x as f32 + y as f32 * 0.6) / a.n(1) + noise(x as f32 / a.n(1) * 2.0, y as f32 / a.n(1) * 2.0, 3) * 0.9;
            let c = unhsv(t + a.n(2) / 360.0, 0.6, 1.0, 0.0);
            let q = screen(p, c, a.k(0) * 0.6);
            grain(add(q, grey(1.0), (t * TAU * 1.5).sin().max(0.0).powi(10) * a.k(3) * 110.0), x, y, a.n(4) * 0.9)
        })
    }),
    fx(X, "Rust / corrosion", "Corrosion=0..100:58; Pitting=0..100:44; Streaks=0..100:36; Dirt=0..100:26; Edge wear=0..100:52", |s, a| {
        let e = s.sobel();
        s.map(|x, y, p| {
            let (u, v) = (x as f32, y as f32);
            let f = fbm(u * 0.012, v * 0.012, 6, 0.6, 3) + (e.at(x, y)[2] / 900.0).min(0.25) * a.k(4) + drip(x, v, s.h as f32, 18, a.k(2) * 0.5, 0.5, 9) * 0.15 * a.k(2);
            let k = smooth(0.75 - a.k(0) * 0.45, 0.85 - a.k(0) * 0.35, f);
            let r = fbm(u * 0.08, v * 0.08, 4, 0.6, 7);
            let c = mixp([88.0, 38.0, 16.0, 0.0], [206.0, 110.0, 42.0, 0.0], r);
            let pit = if noise(u * 0.4, v * 0.4, 5) > 0.88 - a.k(1) * 0.25 { 0.55 } else { 1.0 };
            let dirt = 1.0 - smooth(0.5, 0.8, fbm(u * 0.005, v * 0.005, 4, 0.5, 11)) * a.k(3) * 0.6;
            mul(mixp(p, mul(c, pit), k), dirt)
        })
    }),
    fx(X, "Blood splash", "Splash amount=0..100:52; Drip length=0..100:48; Spread=0..100:42; Darkness=0..100:58; Wet shine=0..100:30", |s, a| splash(s, [150.0 - a.n(3), 6.0, 10.0, 0.0], a.k(0), a.k(1), a.k(2), a.k(4))),
    fx(X, "Ink splatter + drips", "Ink amount=0..100:55; Drip length=0..100:45; Spread=0..100:35; Paper fade=0..100:20", |s, a| {
        let p = s.each(|p| mixp(p, [246.0, 241.0, 230.0, 0.0], a.k(3)));
        splash(&p, [14.0, 14.0, 20.0, 0.0], a.k(0), a.k(1), a.k(2), 0.1)
    }),
    fx(X, "Anime speed lines", "Density=10..100:70; Strength=0..100:65; Focus radius=0..80:18; Center X=0..100:50; Center Y=0..100:50; Contrast=0..100:35", |s, a| {
        let c = cen(s, a, 3);
        let m = s.w.max(s.h) as f32 / 2.0;
        s.map(|x, y, p| {
            let (dx, dy) = (x as f32 - c.0, y as f32 - c.1);
            let t = (dy.atan2(dx) / TAU + 0.5) * a.n(0) * 4.0;
            let i = t.floor() as i32;
            let start = a.k(2) + hash(i, 1, 3) * 0.45;
            let k = (dx.hypot(dy) / m - start).max(0.0).min(1.0);
            let w = 0.5 * hash(i, 2, 3) * (k * 1.6).min(1.0);
            let on = ((w - (t.fract() - 0.5).abs()) * 6.0).clamp(0.0, 1.0);
            let ink = if hash(i, 3, 3) > 0.5 { grey(255.0) } else { grey(10.0) };
            mixp(contrast(p, 1.0 + a.k(5) * 0.6), ink, on * a.k(1))
        })
    }),
    fx(X, "Fake hair", "Hair count=1..100:1; Length=20..600:180; Thickness=0.5..4:1; Curliness=0..100:30; Hair color#=140f0adc", |s, a| {
        s.draw(|c| {
            let mut r = Rng(s.w as u32 ^ (s.h as u32) << 3);
            for _ in 0..a.i(0) {
                let p = (r.r(0.05, 0.95) * s.w as f32, r.r(0.05, 0.95) * s.h as f32);
                let (sn, cs) = (r.f() * TAU).sin_cos();
                let l = a.n(1) * r.r(0.7, 1.1);
                let bend = |r: &mut Rng| l * a.k(3) * r.r(-1.2, 1.2);
                let at = |t: f32, b: f32| (p.0 + cs * l * t - sn * b, p.1 + sn * l * t + cs * b);
                let (b1, b2, b3) = (bend(&mut r), bend(&mut r), bend(&mut r) * 0.4);
                let g = c.geometry(p, &[Seg::Cubic(at(0.33, b1), at(0.66, b2), at(1.0, b3))], false);
                c.stroke_geo(&g, a.n(2), 0, false, a.col(4));
            }
        })
    }),
    fx(X, "Stripe overlay", "Stripe width=2..50:10; Gap width=2..50:10; Angle=0..180:45; Opacity=0..100:40; Color#=000000", |s, a| {
        let (sn, cs) = a.n(2).to_radians().sin_cos();
        s.map(|x, y, p| {
            let n = a.n(0) + a.n(1);
            let t = (x as f32 * sn + y as f32 * cs).rem_euclid(n);
            mixp(p, a.c(4), (a.n(0) / 2.0 - (t - a.n(0) / 2.0).abs() + 0.5).clamp(0.0, 1.0) * a.k(3))
        })
    }),
];
fn splash(s: &Buf, ink: Px, amount: f32, len: f32, spread: f32, shine: f32) -> Buf {
    let m = s.w.min(s.h) as f32;
    let mut r = Rng(23);
    let hubs: Vec<(P, f32)> = (0..(2.0 + amount * 7.0) as i32).map(|_| ((r.f() * s.w as f32, r.f() * s.h as f32 * 0.7), m * r.r(0.03, 0.13) * (0.5 + amount))).collect();
    let mask = s.map(|x, y, _| {
        let (x, y) = (x as f32, y as f32);
        let mut v = 0f32;
        for (c, rad) in &hubs {
            let (dx, dy) = (x - c.0, y - c.1);
            let d = dx.hypot(dy);
            let t = dy.atan2(dx);
            let edge = rad * (0.65 + 0.8 * noise(t * 2.5 + c.0, *rad, 3) + spread * noise(t * 9.0 + c.1, 1.0, 5));
            v = v.max(((edge - d) / 1.5).clamp(0.0, 1.0));
            // Drops thrown outward, and drips that run down.
            if d < rad * (2.0 + spread * 4.0) && noise(x * 0.12, y * 0.12, 8) > 0.86 - spread * 0.08 {
                v = 1.0;
            }
            if dy > 0.0 && dx.abs() < *rad {
                v = v.max(drip(x as i32, y - c.1, m, 13, 0.4, len, c.0 as u32));
            }
        }
        grey(v * 255.0)
    });
    let e = mask.blur(1.5).sobel();
    s.map(|x, y, p| {
        let k = mask.at(x, y)[0] / 255.0;
        let g = e.at(x, y);
        let hi = (g[0] + g[1]).max(0.0) / 6.0 * shine;
        mixp(p, [ink[0] + hi, ink[1] + hi, ink[2] + hi, 0.0], k * 0.96)
    })
}
