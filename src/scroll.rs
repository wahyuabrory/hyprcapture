//! Scrolling capture: follow the page while the user scrolls and join the frames into one long picture.
use crate::capture::*;
use crate::gfx::*;
use crate::i18n::tr;
use crate::img::{Image, MAX_PIXELS, MAX_SIDE, Rect};
use crate::output;
use crate::ui::*;
use crate::win::*;
use anyhow::Result;
use half::f16;
use rayon::prelude::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const MAX_FRAMES: usize = 200;
const MAX_HDR: i64 = 16 * 1024 * 1024;
const MAX_TIME: Duration = Duration::from_secs(300);
const LANE: i32 = 64;

// ---- matching ----
/// One lane is a narrow column. Every row in a lane has a hash and a mean brightness.
struct Prints {
    h: usize,
    /// lanes x rows: hash, zero when the row is blank.
    hash: Vec<Vec<u64>>,
    mean: Vec<Vec<f32>>,
}
fn lanes(w: i32) -> Vec<(i32, i32)> {
    let n = (w / LANE).max(1);
    (0..n).map(|i| (i * w / n, (i + 1) * w / n)).collect()
}
fn prints(i: &Image) -> Prints {
    let h = i.h as usize;
    let (hash, mean) = lanes(i.w)
        .par_iter()
        .map(|(a, b)| {
            let (mut hs, mut ms) = (Vec::with_capacity(h), Vec::with_capacity(h));
            for y in 0..h {
                let row = &i.px[y * i.stride()..][*a as usize * 4..*b as usize * 4];
                let (mut k, mut lo, mut hi, mut sum) = (0xcbf29ce484222325u64, 255u8, 0u8, 0u32);
                for p in row.chunks_exact(4) {
                    let v = u32::from_le_bytes([p[0], p[1], p[2], 0]);
                    k = (k ^ v as u64).wrapping_mul(0x100000001b3);
                    k ^= k >> 29;
                    (lo, hi) = (lo.min(p[1]), hi.max(p[1]));
                    sum += p[1] as u32;
                }
                hs.push(if hi - lo > 8 { k | 1 } else { 0 });
                ms.push(sum as f32 / (b - a) as f32);
            }
            (hs, ms)
        })
        .unzip();
    Prints { h, hash, mean }
}
#[derive(Debug, PartialEq, Clone, Copy)]
enum Found {
    /// The new frame shows the page this many rows lower.
    Move(i32),
    Lost,
    /// Two positions fit equally well.
    Twice,
}
struct Fixed {
    top: usize,
    bottom: usize,
    side: Vec<bool>,
}
/// Rows at the upper and lower edge, and lanes, that did not move although the page did.
fn fixed(a: &Prints, b: &Prints) -> Fixed {
    // Brightness, not the hash: video and dithering change pixels by one step in rows that stand still.
    let still = |l: usize, y: usize| (a.hash[l][y] == 0) == (b.hash[l][y] == 0) && (a.mean[l][y] - b.mean[l][y]).abs() < 0.5;
    let same = |y: usize| (0..a.hash.len()).all(|l| still(l, y));
    let top = (0..a.h).take_while(|y| same(*y)).count();
    let bottom = if top == a.h { 0 } else { (0..a.h).rev().take_while(|y| same(*y)).count() };
    let side = (0..a.hash.len())
        .map(|l| {
            let rows: Vec<usize> = (top..a.h - bottom).filter(|y| a.hash[l][*y] != 0 || b.hash[l][*y] != 0).collect();
            rows.len() > 12 && rows.iter().filter(|y| still(l, **y)).count() * 100 >= rows.len() * 98
        })
        .collect();
    Fixed { top, bottom, side }
}
fn locate(a: &Prints, b: &Prints, f: &Fixed) -> Found {
    let h = a.h as i32;
    let (y0, y1) = (f.top, a.h - f.bottom);
    if y0 >= y1 {
        return Found::Move(0);
    }
    let mut votes: HashMap<i32, f32> = HashMap::new();
    let mut possible = 0;
    for l in (0..a.hash.len()).filter(|l| !f.side[*l]) {
        let mut at: HashMap<u64, Vec<i32>> = HashMap::new();
        for y in y0..y1 {
            if a.hash[l][y] != 0 {
                at.entry(a.hash[l][y]).or_default().push(y as i32);
            }
        }
        for y in y0..y1 {
            if b.hash[l][y] == 0 {
                continue;
            }
            possible += 1;
            // A row that repeats many times says nothing about the position.
            if let Some(v) = at.get(&b.hash[l][y]).filter(|v| v.len() <= 12) {
                for from in v {
                    *votes.entry(from - y as i32).or_default() += 1.0 / v.len() as f32;
                }
            }
        }
    }
    let agree = |d: i32| {
        let (mut ok, mut all) = (0, 0);
        for l in (0..a.hash.len()).filter(|l| !f.side[*l]) {
            for y in y0 as i32..y1 as i32 {
                let from = y + d;
                if from < y0 as i32 || from >= y1 as i32 {
                    continue;
                }
                let (p, q) = (a.hash[l][from as usize], b.hash[l][y as usize]);
                if p != 0 || q != 0 {
                    all += 1;
                    ok += (p == q) as i32;
                }
            }
        }
        (ok, all)
    };
    let mut best: Vec<(i32, f32)> = votes.into_iter().collect();
    best.sort_by(|x, y| y.1.total_cmp(&x.1));
    best.truncate(6);
    let mut fits: Vec<(i32, f32, i32)> = best
        .iter()
        .filter_map(|(d, _)| {
            let (ok, all) = agree(*d);
            // An animation in the page may disagree; most of the overlap must not.
            (ok >= 24 && ok as f32 >= all as f32 * 0.6).then(|| (*d, ok as f32 / all as f32, ok))
        })
        .collect();
    fits.sort_by(|x, y| y.1.total_cmp(&x.1));
    match fits.as_slice() {
        [(d, _, _)] => return Found::Move(*d),
        [(d, s, n), (_, s2, n2), ..] => {
            return if s - s2 > 0.04 || (*n2 as f32) < *n as f32 * 0.5 { Found::Move(*d) } else { Found::Twice };
        }
        [] => {}
    }
    if possible < 24 {
        return Found::Lost;
    }
    // Fractional scrolling changes the glyph edges, so compare the row brightness instead.
    let ls: Vec<usize> = (0..a.hash.len()).filter(|l| !f.side[*l]).collect();
    let error = |d: i32| {
        let (from, to) = ((y0 as i32).max(y0 as i32 - d), (y1 as i32).min(y1 as i32 - d));
        if to - from < (h / 4).max(64) {
            return f32::MAX;
        }
        let (mut e, mut n) = (0.0, 0);
        for l in &ls {
            for y in (from..to).step_by(2) {
                if a.hash[*l][(y + d) as usize] != 0 || b.hash[*l][y as usize] != 0 {
                    e += (a.mean[*l][(y + d) as usize] - b.mean[*l][y as usize]).abs();
                    n += 1;
                }
            }
        }
        if n < 200 { f32::MAX } else { e / n as f32 }
    };
    let all: Vec<(i32, f32)> = (-h * 3 / 4..=h * 3 / 4).into_par_iter().map(|d| (d, error(d))).collect();
    let Some(first) = all.iter().min_by(|x, y| x.1.total_cmp(&y.1)).filter(|x| x.1 < 2.5) else { return Found::Lost };
    let second = all.iter().filter(|x| (x.0 - first.0).abs() > 6).map(|x| x.1).fold(f32::MAX, f32::min);
    if second < first.1 * 1.6 + 0.3 { Found::Twice } else { Found::Move(first.0) }
}

// ---- joining ----
struct Plane {
    bpp: usize,
    rows: VecDeque<Box<[u8]>>,
}
struct Page {
    w: i32,
    h: i32,
    planes: Vec<Plane>,
    /// Page row of the first row in the last accepted frame.
    pos: i32,
    last: Prints,
    frames: usize,
    white: f32,
}
fn bytes(i: &Image, plane: usize) -> &[u8] {
    match plane {
        0 => &i.px,
        _ => {
            let h: &[f16] = i.hdr.as_ref().unwrap();
            // f16 has no padding, so every byte is valid.
            unsafe { std::slice::from_raw_parts(h.as_ptr().cast(), h.len() * 2) }
        }
    }
}
impl Page {
    fn new(i: &Image, white: f32) -> Page {
        let planes = (0..if i.hdr.is_some() { 2 } else { 1 })
            .map(|p| {
                let bpp = if p == 0 { 4 } else { 8 };
                Plane { bpp, rows: bytes(i, p).chunks_exact(i.w as usize * bpp).map(|r| r.into()).collect() }
            })
            .collect();
        Page { w: i.w, h: i.h, planes, pos: 0, last: prints(i), frames: 1, white }
    }
    fn len(&self) -> i32 {
        self.planes[0].rows.len() as i32
    }
    fn full(&self) -> bool {
        let max = if self.planes.len() > 1 { MAX_HDR } else { MAX_PIXELS };
        self.frames >= MAX_FRAMES || self.len() + self.h > MAX_SIDE || (self.len() + self.h) as i64 * self.w as i64 > max
    }
    /// Add the rows that the page does not have yet.
    fn add(&mut self, i: &Image, p: Prints, d: i32, f: &Fixed) {
        let (h, w) = (self.h, self.w as usize);
        let mut pos = self.pos + d;
        let (top, bottom) = (f.top.min(h as usize / 2) as i32, f.bottom.min(h as usize / 2) as i32);
        let lanes = lanes(self.w);
        // The row that a fixed side bar shows most often is its empty background.
        let quiet: Vec<Option<usize>> = f
            .side
            .iter()
            .enumerate()
            .map(|(l, s)| {
                s.then(|| {
                    let mut n: HashMap<(u64, i32), (usize, usize)> = HashMap::new();
                    for y in top as usize..(h - bottom) as usize {
                        n.entry((p.hash[l][y], p.mean[l][y] as i32)).or_insert((0, y)).0 += 1;
                    }
                    n.values().max().map_or(0, |v| v.1)
                })
            })
            .collect();
        let old = self.len();
        let grow_up = (-pos).max(0);
        let grow_down = (pos + h - old).max(0);
        for (k, plane) in self.planes.iter_mut().enumerate() {
            let src = bytes(i, k);
            let bpp = plane.bpp;
            let stride = w * bpp;
            let blank: Box<[u8]> = vec![0; stride].into();
            (0..grow_up).for_each(|_| plane.rows.push_front(blank.clone()));
            (0..grow_down).for_each(|_| plane.rows.push_back(blank.clone()));
            let base = pos + grow_up;
            let (from, to) = if grow_down > 0 {
                // Replace the old lower bar too, because the page continues there.
                ((h - grow_down - bottom).max(top), h)
            } else if grow_up > 0 {
                (0, (grow_up + top).min(h - bottom))
            } else {
                (0, 0)
            };
            for y in from..to {
                let s = &src[y as usize * stride..][..stride];
                let row = &mut plane.rows[(base + y) as usize];
                let bar = y >= h - bottom && grow_down > 0 || y < top && grow_up > 0;
                for (l, (a, b)) in lanes.iter().enumerate() {
                    let (a, b) = (*a as usize * bpp, *b as usize * bpp);
                    match quiet[l] {
                        Some(q) if !bar => row[a..b].copy_from_slice(&src[q * stride + a..q * stride + b]),
                        _ => row[a..b].copy_from_slice(&s[a..b]),
                    }
                }
            }
        }
        pos += grow_up;
        self.pos = pos;
        self.last = p;
        self.frames += 1;
    }
    fn image(&self) -> Image {
        let h = self.len();
        let join = |p: &Plane| p.rows.iter().flat_map(|r| r.iter().copied()).collect::<Vec<u8>>();
        match self.planes.get(1) {
            Some(p) => {
                let v = p.rows.iter().flat_map(|r| r.chunks_exact(2).map(|b| f16::from_ne_bytes([b[0], b[1]]))).collect();
                Image::from_hdr(self.w, h, v, self.white)
            }
            None => Image::new(self.w, h, join(&self.planes[0])),
        }
    }
    /// Small copy for the preview.
    fn small(&self, w: i32, max_h: i32) -> Image {
        let k = (w as f32 / self.w as f32).min(max_h as f32 / self.len() as f32);
        let (sw, sh) = (((self.w as f32 * k) as i32).max(1), ((self.len() as f32 * k) as i32).max(1));
        let mut out = vec![0u8; (sw * sh * 4) as usize];
        out.par_chunks_mut(sw as usize * 4).enumerate().for_each(|(y, o)| {
            for (x, p) in o.chunks_exact_mut(4).enumerate() {
                let mut s = [0u32; 3];
                for j in 0..4 {
                    let row = &self.planes[0].rows[(((y as f32 + (j as f32 + 0.5) / 4.0) / k) as usize).min(self.len() as usize - 1)];
                    for i in 0..4 {
                        let q = (((x as f32 + (i as f32 + 0.5) / 4.0) / k) as usize).min(self.w as usize - 1) * 4;
                        (0..3).for_each(|c| s[c] += row[q + c] as u32);
                    }
                }
                *p.first_chunk_mut::<4>().unwrap() = [(s[0] / 16) as u8, (s[1] / 16) as u8, (s[2] / 16) as u8, 255];
            }
        });
        Image::new(sw, sh, out)
    }
}

// ---- session ----
const GO: u8 = 0;
const FINISH: u8 = 1;
const CANCEL: u8 = 2;
struct Guide {
    all: RectF,
    area: RectF,
    scale: f32,
    born: Instant,
}
struct Preview {
    ui: Ui,
    scale: f32,
    img: Option<Image>,
    rows: i32,
    note: String,
    state: Arc<AtomicU8>,
    auto: Arc<AtomicBool>,
    recenter: Arc<AtomicBool>,
    space_down: bool,
    enter_down: bool,
    born: Instant,
}
thread_local!(static LIVE: RefCell<Option<(Vec<Rc<Window>>, Rc<RefCell<Preview>>)>> = const { RefCell::new(None) });

fn send_wheel_raw(delta: i32) {
    if delta == 0 {
        return;
    }
    unsafe {
        let i = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT { mouseData: delta as u32, dwFlags: MOUSEEVENTF_WHEEL, ..Default::default() } },
        };
        SendInput(&[i], size_of::<INPUT>() as i32);
    }
}

/// Send a smooth wheel scroll (`notches < 0` scrolls down, `notches > 0` scrolls up).
/// Larger steps split into gentle 1-notch pulses so smooth-scrolling browsers do not overshoot.
fn send_wheel(notches: f32, state: &AtomicU8) {
    let sign = if notches < 0.0 { -1.0 } else { 1.0 };
    let mut rem = notches.abs();
    while rem > 0.01 && state.load(Ordering::Relaxed) == GO {
        let step = if rem > 1.25 { 1.0 } else { rem };
        let delta = (sign * step * 120.0).round() as i32;
        send_wheel_raw(if delta == 0 { sign as i32 * 30 } else { delta });
        rem -= step;
        if rem > 0.01 {
            std::thread::sleep(Duration::from_millis(28));
        }
    }
}

/// Pick a point comfortably inside `area` (away from borders/scrollbars) that does not hit `preview`.
fn safe_scroll_point(area: Rect, preview: Rect) -> (i32, i32) {
    let mx = (area.w / 6).min(24);
    let my = (area.h / 6).min(24);
    let inner = Rect::new(area.x + mx, area.y + my, (area.w - 2 * mx).max(1), (area.h - 2 * my).max(1));
    let candidates = [
        (inner.x + inner.w / 2, inner.y + inner.h / 2),
        (inner.x + inner.w / 4, inner.y + inner.h / 2),
        (inner.x + inner.w / 2, inner.y + inner.h / 4),
        (inner.x + inner.w * 3 / 4, inner.y + inner.h / 2),
        (inner.x + inner.w / 2, inner.y + inner.h * 3 / 4),
        (inner.x + 8.min(inner.w / 2), inner.y + 8.min(inner.h / 2)),
    ];
    candidates.into_iter().find(|&(x, y)| !preview.has(x, y)).unwrap_or(candidates[0])
}

/// Begin after the overlay is closed. `notches` is the wheel step that started the session.
pub fn start(area: Rect, m: Monitor, notches: f32) {
    if LIVE.with_borrow(|l| l.is_some()) {
        return;
    }
    let area = area.intersect(&m.rect);
    let cfg = crate::config::Config::load().unwrap_or_default();
    let state = Arc::new(AtomicU8::new(GO));
    let auto = Arc::new(AtomicBool::new(cfg.scroll_auto));
    let recenter = Arc::new(AtomicBool::new(cfg.scroll_auto));
    let s = m.scale;
    let guide = Guide { all: RectF::new(0.0, 0.0, m.rect.w as f32, m.rect.h as f32), area: area.offset(-m.rect.x, -m.rect.y).into(), scale: s, born: Instant::now() };
    let (pw, ph) = ((220.0 * s) as i32, (368.0 * s) as i32);
    let gap = (20.0 * s) as i32;
    let preview_rect = Rect::new(m.work.r() - pw - gap, m.work.b() - ph - gap, pw, ph);
    let initial_note = tr(if cfg.scroll_auto { "Auto scrolling..." } else { "Scroll the page" });
    let view = Rc::new(RefCell::new(Preview {
        ui: Ui::default(),
        scale: s,
        img: None,
        rows: area.h,
        note: initial_note,
        state: state.clone(),
        auto: auto.clone(),
        recenter: recenter.clone(),
        space_down: unsafe { GetAsyncKeyState(VK_SPACE.0 as i32) } < 0,
        enter_down: unsafe { GetAsyncKeyState(VK_RETURN.0 as i32) } < 0,
        born: Instant::now(),
    }));
    let pass = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
    let open = || -> Result<Vec<Rc<Window>>> {
        Ok(vec![
            Window::open(Options { title: "HyprCapture scroll frame", rect: m.rect, style: WS_POPUP, ex: pass | WS_EX_TRANSPARENT | WS_EX_LAYERED, hdr: m.hdr }, Rc::new(RefCell::new(guide)))?,
            Window::open(Options { title: "HyprCapture scroll", rect: preview_rect, style: WS_POPUP, ex: pass, hdr: m.hdr }, view.clone())?,
        ])
    };
    match open() {
        Ok(w) => {
            for w in &w {
                w.exclude_from_capture();
                w.show(false);
            }
            w[1].timer(1, 60);
            LIVE.set(Some((w, view)));
        }
        Err(e) => return crate::log(&format!("scrolling capture: {e:#}")),
    }
    let ui = Remote::new();
    crate::gfx::work(move || {
        let r = follow(area, preview_rect, &m, notches, &state, &auto, &recenter, ui);
        ui.run(move || {
            if let Some((w, _)) = LIVE.take() {
                w.iter().for_each(|w| w.close());
            }
            match r {
                Ok(Some(i)) => crate::editwin::open(i, None),
                Ok(None) => crate::overlay::open(crate::overlay::Request { edit: true, area: Some(area), ..Default::default() }),
                Err(e) => {
                    crate::log(&format!("scrolling capture: {e:#}"));
                    output::toast(&tr("Capture failed"), &format!("{e:#}"), None);
                }
            }
        });
    });
}
fn follow(
    area: Rect,
    preview_rect: Rect,
    m: &Monitor,
    notches: f32,
    state: &AtomicU8,
    auto: &AtomicBool,
    recenter: &AtomicBool,
    ui: Remote,
) -> Result<Option<Image>> {
    let hdr = m.hdr.filter(|_| crate::config::Config::load().is_ok_and(|c| c.screenshot_mode == crate::config::Dynamic::Hdr));
    let crop = area.offset(-m.rect.x, -m.rect.y);
    let mut s = Stream::new(Source::Monitor(m.handle), false, hdr)?;
    let first = s.next(Duration::from_secs(2), Some(crop))?.ok_or_else(|| anyhow::anyhow!("Windows sent no picture"))?;
    let mut page = Page::new(&first, hdr.unwrap_or(1.0));
    let tell = |page: &Page, note: String| {
        let (img, rows) = (page.small((200.0 * m.scale) as i32, (230.0 * m.scale) as i32), page.len());
        ui.run(move || {
            LIVE.with_borrow(|l| {
                if let Some((w, v)) = l {
                    let mut v = v.borrow_mut();
                    (v.img, v.rows, v.note) = (Some(img), rows, note);
                    w[1].redraw();
                }
            });
        });
    };

    if auto.load(Ordering::Relaxed) {
        tell(&page, tr("Auto scrolling..."));
        // Let the overlay finish closing before the first automatic wheel tick.
        std::thread::sleep(Duration::from_millis(220));
    } else {
        send_wheel(notches, state);
        tell(&page, tr("Scroll the page"));
    }

    let begin = Instant::now();
    let mut wait: Option<(Image, Prints, i32, Fixed)> = None;
    let mut lost = false;

    // Closed-loop adaptive auto-scroll state: targets ~35% of usable capture height per step.
    let mut step_notches = 1.0f32;
    let mut px_per_notch: Option<f32> = None;
    let mut usable_h = page.h as f32;
    let mut stalls = 0u8;
    let mut recoveries = 0u8;
    let mut was_auto = auto.load(Ordering::Relaxed);
    let mut hover_paused = false;

    while state.load(Ordering::Relaxed) == GO && begin.elapsed() < MAX_TIME && !page.full() {
        let is_auto = auto.load(Ordering::Relaxed);
        if is_auto != was_auto {
            was_auto = is_auto;
            hover_paused = false;
            stalls = 0;
            recoveries = 0;
            if let Some((i, p, d, f)) = wait.take() {
                page.add(&i, p, d, &f);
            }
            tell(&page, tr(if is_auto { "Auto scrolling..." } else { "Scroll the page" }));
        }

        if is_auto {
            if recenter.swap(false, Ordering::Relaxed) {
                let cp = cursor_pos();
                if preview_rect.has(cp.0, cp.1) || !area.has(cp.0, cp.1) {
                    let (tx, ty) = safe_scroll_point(area, preview_rect);
                    unsafe {
                        let _ = SetCursorPos(tx, ty);
                    }
                    std::thread::sleep(Duration::from_millis(40));
                }
            }
            let cp = cursor_pos();
            if preview_rect.has(cp.0, cp.1) || !area.has(cp.0, cp.1) {
                // Respect the user's cursor when hovering the preview buttons or away from the area.
                if !std::mem::replace(&mut hover_paused, true) {
                    tell(&page, tr(if preview_rect.has(cp.0, cp.1) { "Auto paused on controls" } else { "Move cursor into area" }));
                }
                if let Some(img) = s.next(Duration::from_millis(120), Some(crop))? {
                    if (img.w, img.h) != (page.w, page.h) {
                        break;
                    }
                    let p = prints(&img);
                    let f = fixed(&page.last, &p);
                    if let Found::Move(d) = locate(&page.last, &p, &f)
                        && d != 0
                    {
                        if d.abs() > page.h * 3 / 10 {
                            wait = None;
                            page.add(&img, p, d, &f);
                        } else {
                            wait = Some((img, p, d, f));
                        }
                    }
                }
                continue;
            }
            if std::mem::replace(&mut hover_paused, false) {
                tell(&page, tr("Auto scrolling..."));
            }

            let sent_notches = step_notches;
            send_wheel(-sent_notches, state);

            // Stitch intermediate frames while smooth-scrolling animates, and wait until the page settles.
            let tick_start = Instant::now();
            let mut saw_frame = false;
            let mut moved_total = 0i32;
            let mut bad_hit = false;

            while state.load(Ordering::Relaxed) == GO && auto.load(Ordering::Relaxed) && !page.full() {
                let elapsed = tick_start.elapsed();
                if elapsed >= Duration::from_millis(750) {
                    break;
                }
                let budget = if saw_frame { Duration::from_millis(170) } else { Duration::from_millis(360) };
                let timeout = budget.min(Duration::from_millis(750).saturating_sub(elapsed));
                let Some(img) = s.next(timeout, Some(crop))? else {
                    break;
                };
                saw_frame = true;
                if (img.w, img.h) != (page.w, page.h) {
                    state.store(FINISH, Ordering::Relaxed);
                    break;
                }
                let p = prints(&img);
                let f = fixed(&page.last, &p);
                let cur_usable = (page.h - (f.top + f.bottom) as i32).max(page.h / 2) as f32;
                match locate(&page.last, &p, &f) {
                    Found::Move(0) => wait = None,
                    Found::Move(d) => {
                        usable_h = usable_h * 0.7 + cur_usable * 0.3;
                        bad_hit = false;
                        if d.abs() > page.h * 3 / 10 {
                            wait = None;
                            page.add(&img, p, d, &f);
                            moved_total += d;
                            tell(&page, tr("Auto scrolling..."));
                        } else {
                            wait = Some((img, p, d, f));
                        }
                    }
                    Found::Lost | Found::Twice => {
                        if let Some((i, pp, d, ff)) = wait.take() {
                            page.add(&i, pp, d, &ff);
                            moved_total += d;
                            // Re-try matching the new frame against the freshly committed intermediate frame.
                            let f2 = fixed(&page.last, &p);
                            match locate(&page.last, &p, &f2) {
                                Found::Move(d2) if d2 != 0 => {
                                    wait = Some((img, p, d2, f2));
                                    bad_hit = false;
                                }
                                Found::Move(_) => bad_hit = false,
                                _ => bad_hit = true,
                            }
                        } else {
                            bad_hit = true;
                        }
                    }
                }
            }

            // Commit the settled frame at the end of this scroll step.
            if let Some((i, p, d, f)) = wait.take() {
                page.add(&i, p, d, &f);
                moved_total += d;
                tell(&page, tr("Auto scrolling..."));
            }

            if state.load(Ordering::Relaxed) != GO || !auto.load(Ordering::Relaxed) || page.full() {
                continue;
            }

            if bad_hit && moved_total == 0 {
                recoveries += 1;
                if recoveries <= 3 {
                    // Gently step back up and halve the step size so the matcher locks back on.
                    tell(&page, tr("Adjusting scroll speed..."));
                    send_wheel(sent_notches * 0.5, state);
                    step_notches = (step_notches * 0.5).max(0.25);
                    px_per_notch = None;
                    std::thread::sleep(Duration::from_millis(260));
                } else {
                    auto.store(false, Ordering::Relaxed);
                    was_auto = false;
                    tell(&page, tr("Paused. Scroll manually or Finish."));
                }
                continue;
            }

            if moved_total > 0 {
                stalls = 0;
                recoveries = 0;
                let measured = moved_total as f32 / sent_notches.max(0.25);
                let ema = match px_per_notch {
                    Some(prev) => prev * 0.6 + measured * 0.4,
                    None => measured,
                };
                px_per_notch = Some(ema);
                // Fit step size to ~35% of usable capture height (65% overlap for reliable stitching).
                let target_px = (usable_h * 0.35).clamp(72.0, usable_h * 0.45);
                if moved_total as f32 > usable_h * 0.52 {
                    step_notches = (sent_notches * 0.55).clamp(0.25, 3.0);
                } else {
                    let ideal = (target_px / ema.max(12.0)).clamp(0.25, 3.5);
                    // Snap steps >= 1.0 to 0.5-notch increments; keep fractional only when 1 notch is too big.
                    step_notches = if ideal >= 0.85 { (ideal * 2.0).round() / 2.0 } else { ideal };
                }
                std::thread::sleep(Duration::from_millis(80));
            } else {
                // No movement observed on this tick.
                if sent_notches < 1.0 {
                    // Some classic Win32 apps ignore fractional (< 120) wheel deltas; retry at 1 full notch.
                    step_notches = 1.0;
                    continue;
                }
                stalls += 1;
                if stalls >= 3 {
                    tell(&page, tr("Reached the bottom"));
                    break;
                }
                std::thread::sleep(Duration::from_millis(220));
            }
            continue;
        }

        // Manual scroll mode.
        let Some(img) = s.next(Duration::from_millis(120), Some(crop))? else {
            // The page is at rest: accept the last position.
            if let Some((i, p, d, f)) = wait.take() {
                page.add(&i, p, d, &f);
                tell(&page, tr("Scroll the page"));
            }
            continue;
        };
        if (img.w, img.h) != (page.w, page.h) {
            break;
        }
        let p = prints(&img);
        let f = fixed(&page.last, &p);
        match locate(&page.last, &p, &f) {
            Found::Move(0) => wait = None,
            Found::Move(d) => {
                if d.abs() > page.h * 3 / 10 {
                    wait = None;
                    page.add(&img, p, d, &f);
                    tell(&page, tr("Scroll the page"));
                } else {
                    wait = Some((img, p, d, f));
                }
                if std::mem::take(&mut lost) {
                    tell(&page, tr("Scroll the page"));
                }
            }
            bad => {
                // Keep the last known frame, then ask for a step back.
                if let Some((i, p, d, f)) = wait.take() {
                    page.add(&i, p, d, &f);
                } else if !std::mem::replace(&mut lost, true) {
                    tell(&page, tr(if bad == Found::Twice { "The page repeats here. Scroll back a little." } else { "Too fast. Scroll back a little." }));
                }
            }
        }
    }
    if state.load(Ordering::Relaxed) == CANCEL {
        return Ok(None);
    }
    if let Some((i, p, d, f)) = wait.take() {
        page.add(&i, p, d, &f);
    }
    Ok(Some(page.image()))
}
impl View for Guide {
    fn paint(&mut self, c: &Canvas, _: &Rc<Window>) -> bool {
        let k = ease(self.born.elapsed().as_secs_f32() / 0.12);
        c.fill_outside(self.all, &[c.rrect_geometry(self.area, 0.0)], alpha(rgb(0), k * 80.0 / 255.0));
        c.frame(self.area.inset(-self.scale), 0.0, 2.0 * self.scale, alpha(rgb(0xffffff), k * 0.9));
        k < 1.0
    }
    fn event(&mut self, _: Ev, _: &Rc<Window>) {}
}
impl View for Preview {
    fn paint(&mut self, c: &Canvas, w: &Rc<Window>) -> bool {
        let t = Theme::system();
        let s = self.scale;
        let (ww, wh) = (w.size.get().0 as f32 / s, w.size.get().1 as f32 / s);
        let k = ease(self.born.elapsed().as_secs_f32() / 0.14);
        let mut act = GO;
        let is_auto = self.auto.load(Ordering::Relaxed);
        let mut toggle_auto = false;
        let a = self.ui.frame(c, s, |ui, c| {
            c.layer(k, None, || {
                ui.panel(c, RectF::new(0.0, 0.0, ww, wh), &t);
                if let Some(i) = &self.img {
                    let (iw, ih) = (i.w as f32 / s, i.h as f32 / s);
                    c.image(i, RectF::new(ww / 2.0 - iw / 2.0, 10.0, iw, ih), 1.0);
                }
                c.text(&format!("{} px", self.rows), RectF::new(10.0, wh - 118.0, ww - 20.0, 18.0), &ui_font(12.0), t.ink, Align::Center);
                c.text(&self.note, RectF::new(10.0, wh - 100.0, ww - 20.0, 18.0), &ui_font(12.0), t.muted, Align::Center);
                let label = tr(if is_auto { "Pause auto (Space)" } else { "Auto scroll (Space)" });
                if ui.button(c, RectF::new(10.0, wh - 76.0, ww - 20.0, 30.0), &t, &label, is_auto, true) {
                    toggle_auto = true;
                }
                let b = (ww - 24.0) / 2.0;
                if ui.button(c, RectF::new(10.0, wh - 40.0, b, 30.0), &t, &tr("Cancel"), false, true) {
                    act = CANCEL;
                }
                if ui.button(c, RectF::new(14.0 + b, wh - 40.0, b, 30.0), &t, &tr("Finish"), true, true) {
                    act = FINISH;
                }
            });
        });
        if toggle_auto {
            let next = !is_auto;
            self.auto.store(next, Ordering::Relaxed);
            if next {
                self.recenter.store(true, Ordering::Relaxed);
            }
        }
        if act != GO {
            self.state.store(act, Ordering::Relaxed);
        }
        a || k < 1.0
    }
    fn event(&mut self, ev: Ev, w: &Rc<Window>) {
        self.ui.event(&ev, self.scale);
        // The page has the keyboard, so read the key state.
        if matches!(ev, Ev::Timer(_)) {
            if unsafe { GetAsyncKeyState(VK_ESCAPE.0 as i32) } < 0 {
                self.state.store(CANCEL, Ordering::Relaxed);
            }
            let space = unsafe { GetAsyncKeyState(VK_SPACE.0 as i32) } < 0;
            if space && !self.space_down {
                let next = !self.auto.load(Ordering::Relaxed);
                self.auto.store(next, Ordering::Relaxed);
                if next {
                    self.recenter.store(true, Ordering::Relaxed);
                }
                w.redraw();
            }
            self.space_down = space;
            let enter = unsafe { GetAsyncKeyState(VK_RETURN.0 as i32) } < 0;
            if enter && !self.enter_down {
                self.state.store(FINISH, Ordering::Relaxed);
            }
            self.enter_down = enter;
            return;
        }
        w.redraw();
    }
}
