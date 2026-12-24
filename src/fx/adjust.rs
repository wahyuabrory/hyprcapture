//! Colour adjustments.
use super::*;
const C: &str = "Color";
fn curve(s: &Buf, f: impl Fn(f32) -> f32 + Sync) -> Buf {
    s.each(|p| [f(p[0]), f(p[1]), f(p[2]), p[3]])
}
fn unit(p: Px) -> [f32; 3] {
    [p[0] / 255.0, p[1] / 255.0, p[2] / 255.0]
}
const SEPIA: [[f32; 3]; 3] = [[0.393, 0.769, 0.189], [0.349, 0.686, 0.168], [0.272, 0.534, 0.131]];
pub fn sepia(p: Px) -> Px {
    let f = |m: [f32; 3]| (p[0] * m[0] + p[1] * m[1] + p[2] * m[2]).min(255.0);
    [f(SEPIA[0]), f(SEPIA[1]), f(SEPIA[2]), p[3]]
}
fn s_curve(v: f32) -> f32 {
    v * v * (3.0 - 2.0 * v)
}
/// Black and white points that clip the given share of pixels.
fn percentiles(s: &Buf, clip: f32) -> (f32, f32) {
    let mut hist = [0u32; 256];
    s.p.iter().for_each(|p| hist[lum(*p).clamp(0.0, 255.0) as usize] += 1);
    let limit = (s.p.len() as f32 * clip) as u32;
    let edge = |mut it: &mut dyn Iterator<Item = usize>| {
        let mut n = 0;
        Iterator::find(&mut it, |i| {
            n += hist[*i];
            n > limit
        })
        .unwrap_or(0) as f32
    };
    (edge(&mut (0..256)), edge(&mut (0..256).rev()))
}
pub const LIST: &[Fx] = &[
    fx(C, "Brightness", "Amount=-100..100:0", |s, a| curve(s, |v| v + a.n(0) * 2.55)),
    fx(C, "Contrast", "Amount=-100..100:0", |s, a| {
        let k = ((100.0 + a.n(0)) / 100.0).powi(2);
        s.each(|p| contrast(p, k))
    }),
    fx(C, "Exposure", "Exposure=-100..100:0", |s, a| curve(s, |v| v * 2f32.powf(a.n(0) / 50.0))),
    fx(C, "Gamma", "Amount=0.1..5:1", |s, a| curve(s, |v| 255.0 * (v / 255.0).max(0.0).powf(1.0 / a.n(0).max(0.1)))),
    fx(C, "Levels", "Input black=0..255:0; Input white=0..255:255; Gamma=0.1..5:1; Output black=0..255:0; Output white=0..255:255", |s, a| {
        curve(s, |v| lerp(a.n(3), a.n(4), ((v - a.n(0)) / (a.n(1) - a.n(0)).max(1.0)).clamp(0.0, 1.0).powf(1.0 / a.n(2).max(0.1))))
    }),
    fx(C, "Auto contrast", "Clip percent=0..20:0.5", |s, a| {
        let (lo, hi) = percentiles(s, a.k(0));
        curve(s, |v| (v - lo) * 255.0 / (hi - lo).max(1.0))
    }),
    fx(C, "Shadows / Highlights", "Shadows=-100..100:0; Highlights=-100..100:0", |s, a| {
        s.each(|p| {
            let l = lum(p) / 255.0;
            let k = a.k(0) * (1.0 - l).powi(2) + a.k(1) * l * l;
            [p[0] + k * 110.0, p[1] + k * 110.0, p[2] + k * 110.0, p[3]]
        })
    }),
    fx(C, "Clarity", "Amount=-100..100:0", |s, a| {
        let b = s.blur((s.w.min(s.h) as f32 / 40.0).max(4.0));
        s.map(|x, y, p| {
            let l = lum(p) / 255.0;
            let mid = 1.0 - (2.0 * l - 1.0).powi(2);
            let d = (lum(p) - lum(b.at(x, y))) * a.k(0) * mid;
            [p[0] + d, p[1] + d, p[2] + d, p[3]]
        })
    }),
    fx(C, "Dehaze", "Amount=-100..100:50", |s, a| {
        // Dark channel prior with one air light.
        let dark = s.each(|p| grey(p[0].min(p[1]).min(p[2]))).blur(12.0);
        let mut v: Vec<f32> = s.p.iter().map(|p| lum(*p)).collect();
        v.sort_by(f32::total_cmp);
        let air = v[v.len() * 99 / 100].max(60.0);
        s.map(|x, y, p| {
            let t = (1.0 - a.k(0) * dark.at(x, y)[0] / air).clamp(0.15, 2.0);
            [(p[0] - air) / t + air, (p[1] - air) / t + air, (p[2] - air) / t + air, p[3]]
        })
    }),
    fx(C, "Saturation", "Amount=-100..100:0", |s, a| s.each(|p| saturate(p, 1.0 + a.k(0) * if a.n(0) > 0.0 { 2.0 } else { 1.0 }))),
    fx(C, "Vibrance", "Amount=-100..100:0", |s, a| {
        s.each(|p| {
            let (hi, lo) = (p[0].max(p[1]).max(p[2]), p[0].min(p[1]).min(p[2]));
            saturate(p, 1.0 + a.k(0) * (1.0 - (hi - lo) / 255.0) * 1.5)
        })
    }),
    fx(C, "Hue", "Amount=-180..180:0", |s, a| {
        s.each(|p| {
            let h = hsv(p);
            unhsv(h[0] + a.n(0) / 360.0, h[1], h[2], p[3])
        })
    }),
    fx(C, "Temperature / Tint", "Temperature=-100..100:0; Tint=-100..100:0", |s, a| {
        s.each(|p| [p[0] + a.n(0) * 0.6 + a.n(1) * 0.3, p[1] - a.n(1) * 0.5, p[2] - a.n(0) * 0.6 + a.n(1) * 0.3, p[3]])
    }),
    fx(
        C,
        "Color balance",
        "Shadows red=-100..100:0; Shadows green=-100..100:0; Shadows blue=-100..100:0; Midtones red=-100..100:0; Midtones green=-100..100:0; Midtones blue=-100..100:0; Highlights red=-100..100:0; Highlights green=-100..100:0; Highlights blue=-100..100:0",
        |s, a| {
            s.each(|p| {
                let l = lum(p) / 255.0;
                let (sh, hi) = ((1.0 - l).powi(2), l * l);
                let mid = 1.0 - (2.0 * l - 1.0).abs();
                let f = |c: usize| p[c] + (a.k(c) * sh + a.k(3 + c) * mid + a.k(6 + c) * hi) * 90.0;
                [f(0), f(1), f(2), p[3]]
            })
        },
    ),
    fx(C, "Color matrix", "Rr=-5.0..5:1; Rg=-5..5:0; Rb=-5..5:0; Ra=-5..5:0; Ro=-255..255:0; Gr=-5..5:0; Gg=-5..5:1; Gb=-5..5:0; Ga=-5..5:0; Go=-255..255:0; Br=-5..5:0; Bg=-5..5:0; Bb=-5..5:1; Ba=-5..5:0; Bo=-255..255:0; Ar=-5..5:0; Ag=-5..5:0; Ab=-5..5:0; Aa=-5..5:1; Ao=-255..255:0", |s, a| {
        s.each(|p| {
            let f = |r: usize| (0..4).map(|c| p[c] * a.n(r * 5 + c)).sum::<f32>() + a.n(r * 5 + 4);
            [f(0), f(1), f(2), f(3)]
        })
    }),
    fx(C, "Channel swap", "Swap mode|Red-green,Red-blue,Green-blue,Rotate RGB,Rotate BGR=0", |s, a| {
        let m = [[1, 0, 2], [2, 1, 0], [0, 2, 1], [2, 0, 1], [1, 2, 0]][a.i(0).clamp(0, 4) as usize];
        s.each(|p| [p[m[0]], p[m[1]], p[m[2]], p[3]])
    }),
    fx(C, "Replace color", "Target color#=ffffff; Replace color#=000000; Tolerance=0..255:40", |s, a| {
        let (t, r) = (a.c(0), a.c(1));
        s.each(|p| if (0..3).all(|i| (p[i] - t[i]).abs() <= a.n(2)) { [r[0], r[1], r[2], p[3] * r[3] / 255.0] } else { p })
    }),
    fx(C, "Colorize", "Color#=ffa500; Strength=0..100:50", |s, a| {
        let c = a.c(0);
        s.each(|p| {
            let l = lum(p) / 255.0;
            mixp(p, if l < 0.5 { mul(c, l * 2.0) } else { mixp(c, grey(255.0), l * 2.0 - 1.0) }, a.k(1))
        })
    }),
    fx(C, "Duotone / Gradient map", "Shadow color#=181c4e; Midtone color#=b63c84; Highlight color#=ffe084; Contrast=50..200:110; Gamma=0.1..5:1; Blend=0..100:100", |s, a| {
        let c = [a.c(0), a.c(1), a.c(2)];
        s.each(|p| {
            let l = (lum(contrast(p, a.k(3))) / 255.0).clamp(0.0, 1.0).powf(1.0 / a.n(4).max(0.1));
            mixp(p, if l < 0.5 { mixp(c[0], c[1], l * 2.0) } else { mixp(c[1], c[2], l * 2.0 - 1.0) }, a.k(5))
        })
    }),
    fx(C, "Split toning", "Shadow tint#=283278; Highlight tint#=c8aa64; Strength=0..100:30; Balance=-100..100:0", |s, a| {
        let (sh, hi) = (a.c(0), a.c(1));
        s.each(|p| {
            let l = (lum(p) / 255.0 + a.k(3) * 0.5).clamp(0.0, 1.0);
            let t = mixp(sh, hi, s_curve(l));
            let tl = lum(t);
            [p[0] + (t[0] - tl) * a.k(2), p[1] + (t[1] - tl) * a.k(2), p[2] + (t[2] - tl) * a.k(2), p[3]]
        })
    }),
    fx(C, "Film emulation", "Preset|Classic,Warm,Cool,Faded,Cross processed=0; Tone strength=0..100:65; Grain amount=0..100:12; Fade amount=0..100:10; Contrast amount=50..150:110", |s, a| {
        let tone: [Px; 5] = [[1.04, 1.0, 0.94, 0.0], [1.12, 1.02, 0.86, 0.0], [0.92, 1.0, 1.12, 0.0], [1.02, 1.0, 0.98, 0.0], [1.1, 1.05, 0.82, 0.0]];
        let m = a.i(0).clamp(0, 4) as usize;
        let t = tone[m];
        s.map(|x, y, p| {
            let l = lum(p) / 255.0;
            let q = contrast(p, a.k(4));
            let mut q = mixp(q, [q[0] * t[0], q[1] * t[1], q[2] * t[2], p[3]], a.k(1));
            if m == 4 {
                q = add(q, [0.0, 14.0, 40.0 * (1.0 - l), 0.0], a.k(1));
            }
            let fade = a.k(3) + if m == 3 { 0.2 * a.k(1) } else { 0.0 };
            q = mixp(q, [lerp(46.0, 240.0, l); 4], fade);
            let g = (hash(x, y, 3) - 0.5) * a.n(2) * 1.2;
            [q[0] + g, q[1] + g, q[2] + g, p[3]]
        })
    }),
    fx(C, "Grayscale", "Strength=0..100:100", |s, a| s.each(|p| saturate(p, 1.0 - a.k(0)))),
    fx(C, "Black & White", "", |s, _| {
        s.each(|p| {
            let v = if lum(p) >= 127.5 { 255.0 } else { 0.0 };
            [v, v, v, p[3]]
        })
    }),
    fx(C, "Threshold", "Threshold=0..255:128", |s, a| {
        s.each(|p| {
            let v = if lum(p) >= a.n(0) { 255.0 } else { 0.0 };
            [v, v, v, p[3]]
        })
    }),
    fx(C, "Sepia", "Strength=0..100:100", |s, a| s.each(|p| mixp(p, sepia(p), a.k(0)))),
    fx(C, "Polaroid", "", |s, _| {
        s.each(|p| {
            [
                1.438 * p[0] - 0.062 * p[1] - 0.062 * p[2],
                -0.122 * p[0] + 1.378 * p[1] - 0.122 * p[2],
                -0.016 * p[0] - 0.016 * p[1] + 1.483 * p[2],
                p[3],
            ]
        })
    }),
    fx(C, "Cross process", "Strength=0..100:100", |s, a| {
        s.each(|p| {
            let u = unit(p);
            mixp(p, [s_curve(u[0]) * 255.0, s_curve(u[1]) * 250.0, 30.0 + u[2] * 190.0, 0.0], a.k(0))
        })
    }),
    fx(C, "Lomo", "Strength=0..100:100", |s, a| {
        let (w, h) = s.size();
        s.map(|x, y, p| {
            let u = unit(p);
            let d = ((x as f32 / w - 0.5).hypot(y as f32 / h - 0.5) * 1.5).min(1.0);
            let q = saturate([s_curve(u[0]) * 255.0, s_curve(u[1]) * 255.0, u[2] * 235.0 + 10.0, 0.0], 1.25);
            mixp(p, mul(q, 1.0 - d * d * 0.65), a.k(0))
        })
    }),
    fx(C, "Invert", "", |s, _| curve(s, |v| 255.0 - v)),
    fx(C, "Solarize", "Threshold=0..255:128", |s, a| curve(s, |v| if v > a.n(0) { 255.0 - v } else { v })),
    fx(C, "Posterize", "Levels=2..64:8", |s, a| {
        let n = (a.n(0) - 1.0).max(1.0);
        curve(s, |v| (v / 255.0 * n).round() / n * 255.0)
    }),
    fx(C, "Alpha", "Alpha=0..100:100", |s, a| s.each(|p| [p[0], p[1], p[2], p[3] * a.k(0)])),
];
