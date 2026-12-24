//! HDR pictures as HEIC: an SDR picture plus a gain map (ISO 21496-1). FFmpeg encodes, this file writes the container.
use crate::img::{Image, srgb_to_linear};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

const OFFSET: f32 = 1.0 / 64.0;

/// One HEVC still picture: decoder configuration and slice data.
struct Still {
    config: Vec<u8>,
    data: Vec<u8>,
}
fn encode(px: &[u8], fmt: &str, w: i32, h: i32, crf: u32) -> Result<Still> {
    let cfg = crate::config::Config::load().unwrap_or_default();
    let exe = crate::record::ffmpeg(&cfg).context("HDR files need FFmpeg. Run: winget install Gyan.FFmpeg")?;
    let mut c = Command::new(exe)
        .creation_flags(crate::ocr::NO_WINDOW)
        .args(["-hide_banner", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", fmt, "-s", &format!("{w}x{h}"), "-i", "-"])
        .args(["-frames:v", "1", "-vf", "scale=out_color_matrix=bt709:out_range=pc", "-pix_fmt", "yuv420p", "-color_range", "pc"])
        .args(["-c:v", "libx265", "-preset", "medium", "-profile:v", "main", "-crf", &crf.to_string(), "-x265-params", "log-level=none:keyint=2:info=0:repeat-headers=1", "-f", "hevc", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Cannot start FFmpeg")?;
    let mut i = c.stdin.take().unwrap();
    let out = std::thread::scope(|s| {
        s.spawn(move || drop(i.write_all(px)));
        c.wait_with_output()
    })?;
    if !out.status.success() {
        bail!("FFmpeg: {}", String::from_utf8_lossy(&out.stderr).lines().last().unwrap_or("HEVC encoding failed"));
    }
    still(&out.stdout)
}
/// Split an Annex B stream and build the `hvcC` record.
fn still(s: &[u8]) -> Result<Still> {
    let mut starts: Vec<usize> = s.windows(3).enumerate().filter(|(_, w)| *w == [0, 0, 1]).map(|(i, _)| i + 3).collect();
    starts.push(s.len() + 3);
    let mut sets: [Vec<&[u8]>; 3] = Default::default();
    let mut data = vec![];
    for w in starts.windows(2) {
        let mut n = &s[w[0]..w[1] - 3];
        while let [rest @ .., 0] = n {
            n = rest;
        }
        let Some(b) = n.first() else { continue };
        match b >> 1 & 63 {
            t @ 32..=34 => sets[t as usize - 32].push(n),
            0..=31 => {
                data.extend((n.len() as u32).to_be_bytes());
                data.extend(n);
            }
            _ => {}
        }
    }
    let sps = sets[1].first().context("FFmpeg sent no picture")?;
    // Remove the emulation bytes to read the profile.
    let mut raw = vec![];
    for b in *sps {
        if *b == 3 && raw.ends_with(&[0, 0]) {
            continue;
        }
        raw.push(*b);
    }
    let level = raw.get(3..15).context("The SPS is too short")?;
    let mut config = vec![1u8];
    config.extend(level);
    // No segmentation limit, 4:2:0, 8 bits, one temporal layer, 4-byte lengths.
    config.extend([0xf0, 0, 0xfc, 0xfd, 0xf8, 0xf8, 0, 0, 0x0f, 3]);
    for (t, set) in sets.iter().enumerate() {
        config.push(0x80 | (32 + t as u8));
        config.extend((set.len() as u16).to_be_bytes());
        for n in set {
            config.extend((n.len() as u16).to_be_bytes());
            config.extend(*n);
        }
    }
    Ok(Still { config, data })
}

fn to_2020(c: [f32; 3]) -> [f32; 3] {
    [
        0.627404 * c[0] + 0.329283 * c[1] + 0.043313 * c[2],
        0.069097 * c[0] + 0.919540 * c[1] + 0.011362 * c[2],
        0.016391 * c[0] + 0.088013 * c[1] + 0.895595 * c[2],
    ]
    .map(|v| v.max(0.0))
}
struct Gain {
    px: Vec<u8>,
    min: [f32; 3],
    max: [f32; 3],
    headroom: f32,
}
/// log2 of HDR over SDR for each BT.2020 channel.
fn gain(img: &Image, w: i32, h: i32, white: f32) -> Gain {
    let hdr = img.hdr.as_ref().unwrap();
    let lut: Vec<f32> = (0..256).map(|v| srgb_to_linear(v as f32 / 255.0)).collect();
    let rows: Vec<Vec<[f32; 3]>> = (0..h as usize)
        .into_par_iter()
        .map(|y| {
            (0..w as usize)
                .map(|x| {
                    let i = (y * img.w as usize + x) * 4;
                    let p = &img.px[i..i + 4];
                    let s = to_2020([lut[p[2] as usize], lut[p[1] as usize], lut[p[0] as usize]]);
                    let d = to_2020([0, 1, 2].map(|c| hdr[i + c].to_f32() / white));
                    [0, 1, 2].map(|c| ((d[c] + OFFSET) / (s[c] + OFFSET)).log2())
                })
                .collect()
        })
        .collect();
    let (mut min, mut max) = ([f32::MAX; 3], [f32::MIN; 3]);
    for p in rows.iter().flatten() {
        for c in 0..3 {
            (min[c], max[c]) = (min[c].min(p[c]), max[c].max(p[c]));
        }
    }
    for c in 0..3 {
        max[c] = max[c].max(min[c] + 0.01);
    }
    let px = rows.par_iter().flat_map_iter(|r| r.iter().flat_map(|p| [0, 1, 2].map(|c| ((p[c] - min[c]) / (max[c] - min[c]) * 255.0 + 0.5) as u8))).collect();
    let peak = hdr.par_chunks_exact(4).map(|p| p[..3].iter().fold(0f32, |m, v| m.max(v.to_f32()))).reduce(|| 0.0, f32::max) / white;
    Gain { px, min, max, headroom: peak.max(1.01).log2() }
}

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend(kind);
    v.extend(body);
    v
}
fn full(kind: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> Vec<u8> {
    let mut b = vec![version];
    b.extend(&flags.to_be_bytes()[1..]);
    b.extend(body);
    bx(kind, &b)
}
/// The `tmap` item: how a display builds the HDR picture.
fn tone_map(g: &Gain) -> Vec<u8> {
    const D: u32 = 1 << 20;
    let mut v = vec![0, 0, 0, 0, 0];
    // Three channels; the gain is in the colour space of the HDR picture.
    v.push(0x80);
    let u = |v: &mut Vec<u8>, x: f32| {
        v.extend(((x * D as f32).round() as i32).to_be_bytes());
        v.extend(D.to_be_bytes());
    };
    u(&mut v, 0.0);
    u(&mut v, g.headroom);
    for c in 0..3 {
        for x in [g.min[c], g.max[c], 1.0, OFFSET, OFFSET] {
            u(&mut v, x);
        }
    }
    v
}
pub fn save(img: &Image, path: &Path, white: f32) -> Result<()> {
    if img.hdr.is_none() {
        bail!("This picture has no HDR pixels");
    }
    // 4:2:0 needs even sizes.
    let (w, h) = (img.w & !1, img.h & !1);
    if w < 2 || h < 2 {
        bail!("This picture is too small for HEIC");
    }
    let g = gain(img, w, h, white);
    let base = if (w, h) == (img.w, img.h) { img.px.clone() } else { img.sdr().crop(crate::img::Rect::new(0, 0, w, h)).px };
    let (a, b) = std::thread::scope(|s| {
        let a = s.spawn(|| encode(&base, "bgra", w, h, 10));
        let b = encode(&g.px, "rgb24", w, h, 10);
        (a.join().unwrap_or_else(|_| bail!("encoder thread failed")), b)
    });
    let (a, b) = (a?, b?);
    let map = tone_map(&g);

    let mut meta = full(b"hdlr", 0, 0, b"\0\0\0\0pict\0\0\0\0\0\0\0\0\0\0\0\0\0");
    meta.extend(full(b"pitm", 0, 0, &[0, 1]));
    let info = |id: u8, kind: &[u8; 4], hidden: u32| full(b"infe", 2, hidden, &[&[0, id, 0, 0][..], kind, &[0]].concat());
    meta.extend(full(b"iinf", 0, 0, &[vec![0, 3], info(1, b"hvc1", 0), info(2, b"hvc1", 1), info(3, b"tmap", 0)].concat()));
    // Item 3 is made from the picture and the gain map.
    meta.extend(full(b"iref", 0, 0, &bx(b"dimg", &[0, 3, 0, 2, 0, 1, 0, 2])));
    let size = full(b"ispe", 0, 0, &[(w as u32).to_be_bytes(), (h as u32).to_be_bytes()].concat());
    let color = |p: u8, t: u8, m: u8| bx(b"colr", &[b"nclx", &[0, p, 0, t, 0, m, 0x80][..]].concat());
    let props = [
        bx(b"hvcC", &a.config),
        size,
        full(b"pixi", 0, 0, &[3, 8, 8, 8]),
        color(1, 13, 1),
        bx(b"hvcC", &b.config),
        color(2, 2, 1),
        color(9, 16, 9),
        full(b"pixi", 0, 0, &[3, 10, 10, 10]),
    ]
    .concat();
    // The top bit marks a property that a reader must understand.
    let uses = [&[0, 0, 0, 3][..], &[0, 1, 4, 0x81, 2, 3, 4], &[0, 2, 4, 0x85, 2, 3, 6], &[0, 3, 3, 2, 7, 8]].concat();
    meta.extend(bx(b"iprp", &[bx(b"ipco", &props), full(b"ipma", 0, 0, &uses)].concat()));
    // Readers without gain maps use item 1 in place of item 3.
    let pair = [9u32, 2, 3, 1].iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<_>>();
    meta.extend(bx(b"grpl", &full(b"altr", 0, 0, &pair)));

    let head = bx(b"ftyp", b"heic\0\0\0\0mif1heictmapmiaf");
    let parts = [&a.data, &b.data, &map];
    // iloc has a fixed size, so the data offsets are known before it is written.
    let iloc_len = 12 + 4 + parts.len() * 14;
    let mut at = head.len() + 12 + meta.len() + iloc_len + 8;
    let mut loc = vec![0x44, 0, 0, 3];
    for (i, p) in parts.iter().enumerate() {
        loc.extend([0, i as u8 + 1, 0, 0, 0, 1]);
        loc.extend((at as u32).to_be_bytes());
        loc.extend((p.len() as u32).to_be_bytes());
        at += p.len();
    }
    meta.extend(full(b"iloc", 0, 0, &loc));
    let file = [head, full(b"meta", 0, 0, &meta), bx(b"mdat", &[&a.data[..], &b.data, &map].concat())].concat();
    std::fs::write(path, file).with_context(|| format!("Cannot write {}", path.display()))
}
