//! The frozen capture overlay: selection, toolbar and in-place editing.
use crate::capture::*;
use crate::config::*;
use crate::doc::Doc;
use crate::editor::{Act, Editor};
use crate::gfx::*;
use crate::i18n::tr;
use crate::img::{Image, Rect};
use crate::output::{self, Deliver, Reply};
use crate::record;
use crate::ui::*;
use crate::win::*;
use anyhow::Result;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::ID2D1Bitmap1;
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;

type Picked = Box<dyn FnOnce(Option<Image>)>;
#[derive(Default)]
pub struct Request {
    pub mode: Option<Mode>,
    pub edit: bool,
    pub record: bool,
    pub save: Option<bool>,
    pub copy: Option<bool>,
    pub path: Option<PathBuf>,
    pub reply: Option<Reply>,
    pub pick: Option<Picked>,
    /// Start in the editor with this area.
    pub area: Option<Rect>,
    /// Record in this format.
    pub format: Option<Format>,
    /// Start a scrolling capture of the selected area.
    pub scroll: bool,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Target {
    Region(Rect),
    Window(usize),
    Full(FullScope),
}
/// Edges under the pointer: 1 left, 2 right, 4 top, 8 bottom, 16 inside.
type Edge = u8;

struct Overlay {
    cfg: Config,
    req: Request,
    mode: Mode,
    meta: Meta,
    mons: Vec<Monitor>,
    shots: Vec<Image>,
    bitmaps: Vec<ID2D1Bitmap1>,
    wins: Vec<WindowInfo>,
    /// Live pictures of windows, for covered ones and for a fast result.
    views: HashMap<isize, Image>,
    asking: Option<isize>,
    hdr: bool,
    origin: (i32, i32),
    active: usize,
    record: bool,
    /// Pointer on the desktop.
    at: (i32, i32),
    drag: Option<(Edge, (i32, i32), Rect)>,
    sel: Rect,
    pending: Option<Target>,
    cycle: Option<(Vec<usize>, usize)>,
    wheel: f32,
    ui: Ui,
    theme: Theme,
    born: Instant,
    leaving: Option<Instant>,
    edit: Option<(Editor, Target)>,
    devices: (Vec<(String, String)>, Vec<(String, String)>),
    cameras: Vec<String>,
    cameras_loaded: bool,
    rec_more: bool,
    error: String,
    scale: f32,
}
type Live = (Rc<Window>, Rc<RefCell<Overlay>>);
thread_local!(static CURRENT: RefCell<Option<Live>> = const { RefCell::new(None) });

pub fn is_open() -> bool {
    CURRENT.with_borrow(|c| c.is_some())
}
pub fn cancel() {
    if let Some((w, v)) = CURRENT.with_borrow(|c| c.clone()) {
        v.borrow_mut().leave();
        w.redraw();
    }
}
pub fn pick(f: Picked) {
    open(Request { pick: Some(f), ..Default::default() });
}
pub fn open(req: Request) {
    if is_open() {
        return;
    }
    if let Err(e) = start(req) {
        crate::log(&format!("overlay: {e:#}"));
        output::toast(&tr("Capture failed"), &format!("{e:#}"), None);
    }
}
fn load_config() -> Config {
    Config::load().unwrap_or_else(|e| {
        output::toast(&tr("The settings file has an error"), &format!("{e:#}"), None);
        Config::default()
    })
}
fn start(req: Request) -> Result<()> {
    let mut cfg = load_config();
    if let Some(f) = req.format {
        // An animation plays well at 15 frames per second and stays small.
        (cfg.record_format, cfg.record_codec, cfg.record_fps, cfg.remember_settings) = (f, Codec::Auto, 15, false);
    }
    crate::i18n::set(&cfg.language);
    let meta = if cfg.dynamic_window_metadata { foreground_meta() } else { Meta::default() };
    let mons = monitors();
    let at = cursor_pos();
    let active = mons.iter().position(|m| m.rect.has(at.0, at.1)).unwrap_or(0);
    let shots = grab_monitors(&mons, cfg.include_cursor).into_iter().collect::<Result<Vec<_>>>()?;
    let wins = windows(&mons);
    let area = match cfg.overlay_scope {
        OverlayScope::Fix => mons[active].rect,
        _ => mons.iter().fold(mons[active].rect, |r, m| r.union(&m.rect)),
    };
    let white = mons.iter().find_map(|m| m.hdr);
    let hdr = white.is_some() && cfg.screenshot_mode == Dynamic::Hdr;
    let mode = req.mode.unwrap_or(cfg.default_mode);
    let scale = mons[active].scale;
    let v = Rc::new(RefCell::new(Overlay {
        mode,
        record: req.record,
        cfg,
        req,
        meta,
        shots,
        bitmaps: vec![],
        wins,
        views: HashMap::new(),
        asking: None,
        hdr,
        origin: (area.x, area.y),
        active,
        mons,
        at,
        drag: None,
        sel: Rect::default(),
        pending: None,
        cycle: None,
        wheel: 0.0,
        ui: Ui::default(),
        theme: Theme::system(),
        born: Instant::now(),
        leaving: None,
        edit: None,
        devices: Default::default(),
        cameras: vec![],
        cameras_loaded: false,
        rec_more: false,
        error: String::new(),
        scale,
    }));
    if v.borrow().record {
        v.borrow_mut().load_record_devices();
    }
    let w = Window::open(Options { title: "HyprCapture overlay", rect: area, style: WS_POPUP, ex: WS_EX_TOPMOST | WS_EX_TOOLWINDOW, hdr: white }, v.clone())?;
    w.exclude_from_capture();
    if let Some(r) = v.borrow().req.area {
        let (v, w) = (v.clone(), w.clone());
        defer(move || v.borrow_mut().take(Target::Region(r), &w));
    }
    CURRENT.set(Some((w.clone(), v)));
    w.show(true);
    // A program in the foreground can keep the keyboard. A synthetic Alt press lifts that lock.
    unsafe {
        if GetForegroundWindow() != w.hwnd {
            let key = |up| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_MENU, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) }, ..Default::default() } } };
            SendInput(&[key(false), key(true)], size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(w.hwnd);
        }
    }
    Ok(())
}

/// Capture at once, without the overlay.
pub fn quick(req: Request) {
    let run = || -> Result<()> {
        let cfg = load_config();
        crate::i18n::set(&cfg.language);
        let mode = req.mode.unwrap_or(Mode::Fullscreen);
        let meta = foreground_meta();
        let mons = monitors();
        let at = cursor_pos();
        let hdr = (cfg.screenshot_mode == Dynamic::Hdr).then(|| mons.iter().find_map(|m| m.hdr)).flatten();
        let docs = if mode == Mode::Window {
            let front = unsafe { GetForegroundWindow().0 as isize };
            let wins = windows(&mons);
            let i = wins.iter().find(|w| w.hwnd == front).or(wins.first()).ok_or_else(|| anyhow::anyhow!("There is no window to capture"))?;
            let m = monitor_of(&mons, i.rect);
            let img = match grab(Source::Window(i.hwnd), cfg.include_cursor, m.hdr) {
                Ok(img) => img,
                Err(e) => {
                    crate::log(&format!("window picture: {e:#}"));
                    let shots = grab_monitors(&mons, cfg.include_cursor).into_iter().collect::<Result<Vec<_>>>()?;
                    stitch(&mons, &shots, i.rect)
                }
            };
            let behind = (cfg.window_background == WindowBg::Real).then(|| grab_monitors(&mons, false).into_iter().collect::<Result<Vec<_>>>()).transpose()?;
            vec![compose(i, &img, &cfg, m, |r| behind.as_ref().map(|b| stitch(&mons, b, r)))?.0]
        } else {
            let shots = grab_monitors(&mons, cfg.include_cursor).into_iter().collect::<Result<Vec<_>>>()?;
            full(&mons, &shots, cfg.fullscreen_scope, at).into_iter().map(|x| x.0).collect()
        };
        if req.edit {
            docs.into_iter().for_each(|i| crate::editwin::open(i, None));
            return Ok(());
        }
        finish(docs.into_iter().map(Doc::new).collect(), &cfg, &req, mode, meta, at, hdr);
        Ok(())
    };
    if let Err(e) = run() {
        crate::log(&format!("capture: {e:#}"));
        match &req.reply {
            Some(r) => drop(r.send(Err(format!("{e:#}")))),
            None => output::toast(&tr("Capture failed"), &format!("{e:#}"), None),
        }
    }
}
fn finish(docs: Vec<Doc>, cfg: &Config, req: &Request, mode: Mode, meta: Meta, at: (i32, i32), hdr: Option<f32>) {
    let cli = req.reply.is_some();
    let d = Deliver {
        save: !cli && req.save.unwrap_or(cfg.save),
        copy: !cli && req.copy.unwrap_or(cfg.clipboard),
        thumb: !cli,
        path: req.path.clone(),
        mode,
        meta,
        at,
        hdr,
        reply: req.reply.clone(),
    };
    output::deliver(docs, d, cfg.clone());
}
fn monitor_of(mons: &[Monitor], r: Rect) -> &Monitor {
    mons.iter().max_by_key(|m| { let i = m.rect.intersect(&r); if i.empty() { 0 } else { i.w as i64 * i.h as i64 } }).unwrap()
}
fn stitch(mons: &[Monitor], shots: &[Image], r: Rect) -> Image {
    if let Some(i) = mons.iter().position(|m| m.rect.intersect(&r) == r) {
        return shots[i].crop(r.offset(-mons[i].rect.x, -mons[i].rect.y));
    }
    let mut out = Image::blank(r.w, r.h);
    for (m, s) in mons.iter().zip(shots) {
        out.blit(s, m.rect.x - r.x, m.rect.y - r.y);
    }
    out
}
fn full(mons: &[Monitor], shots: &[Image], scope: FullScope, at: (i32, i32)) -> Vec<(Image, Rect)> {
    match scope {
        FullScope::PerMonitor => mons.iter().zip(shots).map(|(m, s)| (s.clone(), m.rect)).collect(),
        FullScope::Current => {
            let i = mons.iter().position(|m| m.rect.has(at.0, at.1)).unwrap_or(0);
            vec![(shots[i].clone(), mons[i].rect)]
        }
        FullScope::All => {
            let r = mons.iter().skip(1).fold(mons[0].rect, |r, m| r.union(&m.rect));
            vec![(stitch(mons, shots, r), r)]
        }
    }
}
/// Cut the window to its rounded shape and put it on the selected background. Returns the desktop position too.
fn compose(i: &WindowInfo, img: &Image, cfg: &Config, m: &Monitor, behind: impl FnOnce(Rect) -> Option<Image>) -> Result<(Image, Rect)> {
    let s = m.scale;
    if cfg.window_only {
        if i.fullscreen {
            return Ok((img.clone(), i.rect));
        }
        // Windows draws a thin border around a window with round corners. Other windows get the same corners.
        // The cut is a little rounder than the window, so the soft light border does not stay in the corners.
        let e = if i.radius > 0.0 { s.round() as i32 } else { 0 };
        let p = img.crop(img.rect().inflate(-e));
        let r = RectF::new(0.0, 0.0, p.w as f32, p.h as f32);
        let out = gpu().render(p.w, p.h, m.hdr.filter(|_| p.hdr.is_some()), |c| {
            c.layer(1.0, Some(&c.rrect_geometry(r, i.radius.max(8.0 * s) + s)), || c.image(&p, r, 1.0));
        })?;
        return Ok((out, i.rect.inflate(-e)));
    }
    let shadow = cfg.window_shadow == Decoration::Keep && !i.fullscreen && i.radius > 0.0;
    let edge = if cfg.window_border == Decoration::Remove && !i.fullscreen { s.round() } else { 0.0 };
    let pad = if shadow { (36.0 * s).round() as i32 } else { 0 };
    let (w, h) = (img.w, img.h);
    let out = Rect::new(i.rect.x - pad, i.rect.y - pad, w + pad * 2, h + pad * 2);
    let real = if cfg.window_background == WindowBg::Real { behind(out) } else { None };
    let bg = match cfg.window_background {
        WindowBg::White => Some(rgb(0xffffff)),
        WindowBg::Black => Some(rgb(0)),
        WindowBg::FollowSystem => Some(rgb(if system_dark() { 0 } else { 0xffffff })),
        _ => None,
    };
    let full = RectF::new(0.0, 0.0, out.w as f32, out.h as f32);
    let r = RectF::new(pad as f32, pad as f32, w as f32, h as f32);
    let cut = r.inset(edge);
    let rad = (i.radius - edge).max(0.0);
    let img = gpu().render(out.w, out.h, m.hdr.filter(|_| img.hdr.is_some()), |c| {
        if let Some(b) = bg {
            c.fill(full, b);
        }
        if let Some(b) = &real {
            c.image(b, full, 1.0);
        }
        if shadow {
            c.shadow(14.0 * s, (0.0, 8.0 * s), alpha(rgb(0), 0.42), |c| c.rrect(cut, rad, rgb(0)));
        }
        let g = c.rrect_geometry(cut, rad);
        c.layer(1.0, Some(&g), || c.image(img, r, 1.0));
    })?;
    Ok((img, out))
}

const HOLD: f32 = 7.0;
fn edge_at(r: Rect, p: (i32, i32), s: f32) -> Edge {
    let d = (HOLD * s) as i32;
    if r.empty() || !r.inflate(d).has(p.0, p.1) {
        return 0;
    }
    let mut e = 0;
    if (p.0 - r.x).abs() <= d {
        e |= 1
    } else if (p.0 - r.r()).abs() <= d {
        e |= 2
    }
    if (p.1 - r.y).abs() <= d {
        e |= 4
    } else if (p.1 - r.b()).abs() <= d {
        e |= 8
    }
    if e == 0 { 16 } else { e }
}
/// A dark cross with a white edge, readable on every picture. Made once per scale.
fn cross_cursor(scale: f32) -> Option<HCURSOR> {
    thread_local!(static MADE: RefCell<Vec<(u32, HCURSOR)>> = const { RefCell::new(vec![]) });
    let key = (scale * 100.0) as u32;
    if let Some(c) = MADE.with_borrow(|m| m.iter().find(|e| e.0 == key).map(|e| e.1)) {
        return Some(c);
    }
    let (arm, thick) = ((11.0 * scale) as i32, (2.0 * scale).round() as i32);
    let edge = (2.0 * scale) as i32;
    let mid = arm + edge + 2;
    let n = mid * 2 + 1;
    let inside = |x: i32, y: i32, grow: i32| {
        // An even thickness puts the extra pixel at the left and at the top.
        let bar = |v: i32| (mid - thick / 2 - grow..mid - thick / 2 + thick + grow).contains(&v);
        let long = |v: i32| (mid - arm - grow..mid + arm + grow).contains(&v);
        long(x) && bar(y) || long(y) && bar(x)
    };
    let px: Vec<u32> = (0..n * n)
        .map(|i| match (i % n, i / n) {
            (x, y) if inside(x, y, 0) => 0xff1c1c1e,
            (x, y) if inside(x, y, edge) => 0xffffffff,
            (x, y) if inside(x, y, edge + 1) => 0x40000000,
            _ => 0,
        })
        .collect();
    unsafe {
        let color = CreateBitmap(n, n, 1, 32, Some(px.as_ptr().cast()));
        let mask = CreateBitmap(n, n, 1, 1, Some(vec![0u8; ((n + 15) / 16 * 2 * n) as usize].as_ptr().cast()));
        let made = CreateIconIndirect(&ICONINFO { fIcon: false.into(), xHotspot: mid as u32, yHotspot: mid as u32, hbmMask: mask, hbmColor: color });
        let _ = (DeleteObject(color.into()), DeleteObject(mask.into()));
        let c = HCURSOR(made.ok()?.0);
        MADE.with_borrow_mut(|m| m.push((key, c)));
        Some(c)
    }
}
fn edge_cursor(e: Edge) -> PCWSTR {
    match e {
        1 | 2 => IDC_SIZEWE,
        4 | 8 => IDC_SIZENS,
        5 | 10 => IDC_SIZENWSE,
        6 | 9 => IDC_SIZENESW,
        16 => IDC_SIZEALL,
        _ => IDC_CROSS,
    }
}
fn clamp_to(p: (i32, i32), r: Rect) -> (i32, i32) {
    (p.0.clamp(r.x, r.r()), p.1.clamp(r.y, r.b()))
}
fn dragged(e: Edge, from: (i32, i32), old: Rect, p: (i32, i32), lim: Rect) -> Rect {
    if e == 0 {
        let mut p = p;
        if shift() {
            // Keep a square.
            let d = (p.0 - from.0).abs().max((p.1 - from.1).abs());
            p = (from.0 + d * (p.0 - from.0).signum(), from.1 + d * (p.1 - from.1).signum());
        }
        return Rect::from_points(from, clamp_to(p, lim)).intersect(&lim);
    }
    let (dx, dy) = (p.0 - from.0, p.1 - from.1);
    if e == 16 {
        return old.offset(dx.clamp(lim.x - old.x, lim.r() - old.r()), dy.clamp(lim.y - old.y, lim.b() - old.b()));
    }
    let (mut a, mut b) = ((old.x, old.y), (old.r(), old.b()));
    if e & 1 != 0 { a.0 += dx }
    if e & 2 != 0 { b.0 += dx }
    if e & 4 != 0 { a.1 += dy }
    if e & 8 != 0 { b.1 += dy }
    Rect::from_points(clamp_to(a, lim), clamp_to(b, lim))
}
fn valid(r: Rect) -> bool {
    r.w > 4 && r.h > 4
}

#[derive(Clone, Copy, PartialEq)]
enum Ctl {
    Mode(Mode),
    Range,
    Sel(&'static str),
    CamShape,
    More,
    /// The window without space around it.
    Only,
    Record,
    Close,
    Ok,
    Gap,
}
impl Overlay {
    fn area(&self) -> Rect {
        match self.cfg.overlay_scope {
            OverlayScope::Fix => self.mons[self.active].rect,
            _ => self.mons.iter().fold(self.mons[self.active].rect, |r, m| r.union(&m.rect)),
        }
    }
    fn local(&self, r: Rect) -> RectF {
        r.offset(-self.origin.0, -self.origin.1).into()
    }
    fn fusion(&self) -> bool {
        self.cfg.fusion_mode && self.mode != Mode::Fullscreen
    }
    fn hovered(&self) -> Option<usize> {
        if let Some((list, i)) = &self.cycle {
            return list.get(*i).copied();
        }
        self.wins.iter().position(|w| w.rect.has(self.at.0, self.at.1))
    }
    /// The target under the pointer, before a click.
    fn aim(&self) -> Option<Target> {
        if let Some(p) = self.pending {
            return Some(p);
        }
        if self.drag.is_some() && valid(self.sel) {
            return Some(Target::Region(self.sel));
        }
        match self.mode {
            Mode::Fullscreen => Some(Target::Full(self.cfg.fullscreen_scope)),
            Mode::Window => self.hovered().map(Target::Window),
            Mode::Region if self.cfg.fusion_mode => self.hovered().map(Target::Window),
            Mode::Region => None,
        }
    }
    fn rect_of(&self, t: Target) -> Rect {
        match t {
            Target::Region(r) => r,
            Target::Window(i) => self.wins[i].rect,
            Target::Full(FullScope::Current) => self.mons.iter().find(|m| m.rect.has(self.at.0, self.at.1)).unwrap_or(&self.mons[self.active]).rect,
            Target::Full(_) => self.area(),
        }
    }
    fn covered(&self, i: usize) -> bool {
        self.wins[..i].iter().any(|w| !w.rect.intersect(&self.wins[i].rect).empty())
    }
    /// Take the picture of the aimed window on a worker, one at a time.
    fn look_ahead(&mut self) {
        let Some(Target::Window(i)) = self.aim() else { return };
        let h = self.wins[i].hwnd;
        if self.asking.is_some() || self.views.contains_key(&h) || self.record {
            return;
        }
        self.asking = Some(h);
        let (hdr, cursor) = (monitor_of(&self.mons, self.wins[i].rect).hdr, self.cfg.include_cursor);
        let ui = Remote::new();
        crate::gfx::work(move || {
            let img = grab(Source::Window(h), cursor, hdr);
            ui.run(move || {
                let Some((w, v)) = CURRENT.with_borrow(|c| c.clone()) else { return };
                let mut v = v.borrow_mut();
                v.asking = None;
                match img {
                    Ok(i) => drop(v.views.insert(h, i)),
                    // The screen picture still shows this window.
                    Err(e) => {
                        crate::log(&format!("window picture: {e:#}"));
                        if let Some(r) = v.wins.iter().find(|w| w.hwnd == h).map(|w| w.rect) {
                            let i = stitch(&v.mons, &v.shots, r);
                            v.views.insert(h, i);
                        }
                    }
                }
                w.redraw();
            });
        });
    }
    fn picture(&mut self, t: Target) -> Result<Vec<(Image, Rect)>> {
        Ok(match t {
            Target::Region(r) => vec![(stitch(&self.mons, &self.shots, r), r)],
            Target::Full(s) => full(&self.mons, &self.shots, s, self.at),
            Target::Window(i) => {
                let w = &self.wins[i];
                let m = monitor_of(&self.mons, w.rect);
                let img = match self.views.get(&w.hwnd) {
                    Some(i) => i.clone(),
                    None => grab(Source::Window(w.hwnd), self.cfg.include_cursor, m.hdr).unwrap_or_else(|_| stitch(&self.mons, &self.shots, w.rect)),
                };
                vec![compose(w, &img, &self.cfg, m, |r| Some(stitch(&self.mons, &self.shots, r)))?]
            }
        })
    }
    fn meta_of(&self, t: Target) -> Meta {
        match t {
            Target::Window(i) => Meta { class: self.wins[i].exe.clone(), title: self.wins[i].title.clone() },
            _ => self.meta.clone(),
        }
    }
    fn mode_of(t: Target) -> Mode {
        match t {
            Target::Region(_) => Mode::Region,
            Target::Window(_) => Mode::Window,
            Target::Full(_) => Mode::Fullscreen,
        }
    }
    fn white(&self) -> Option<f32> {
        if self.hdr { self.mons.iter().find_map(|m| m.hdr) } else { None }
    }
    fn leave(&mut self) {
        if self.leaving.is_some() {
            return;
        }
        self.leaving = Some(Instant::now());
        if let Some(f) = self.req.pick.take() {
            defer(move || f(None));
        }
    }
    /// A click or Enter chose this target.
    fn choose(&mut self, t: Target, w: &Rc<Window>) {
        let t = match t {
            Target::Window(i) if self.wins[i].fullscreen && self.cfg.capture_fullscreen_clients_as_monitor => Target::Full(FullScope::Current),
            t => t,
        };
        if self.cfg.confirm_before_capture && self.pending.is_none() && self.req.pick.is_none() && !self.req.edit {
            if let Target::Region(r) = t {
                self.sel = r;
            }
            self.pending = Some(t);
        } else {
            self.take(t, w);
        }
        w.redraw();
    }
    fn take(&mut self, t: Target, w: &Rc<Window>) {
        if self.record {
            return self.begin_record(t);
        }
        if self.req.scroll {
            let r = self.rect_of(t);
            let m = monitor_of(&self.mons, r).clone();
            self.leaving = Some(Instant::now());
            return defer(move || crate::scroll::start(r, m, -1.0));
        }
        let mut pics = match self.picture(t) {
            Ok(p) => p,
            Err(e) => {
                self.error = format!("{e:#}");
                return;
            }
        };
        if let Some(f) = self.req.pick.take() {
            let i = pics.swap_remove(0).0;
            self.leaving = Some(Instant::now());
            return defer(move || f(Some(i)));
        }
        if self.req.edit {
            if pics.len() > 1 {
                pics = full(&self.mons, &self.shots, FullScope::All, self.at);
            }
            let (img, r) = pics.swap_remove(0);
            let mut ed = Editor::new(img, &self.cfg);
            ed.in_place = true;
            ed.can_scroll = !matches!(t, Target::Full(_)) && self.req.reply.is_none();
            ed.hdr = self.white();
            let l = self.local(r);
            ed.place((l.x, l.y));
            self.theme = ed.theme;
            self.pending = None;
            self.sel = r;
            if let Target::Window(i) = t {
                self.sel = self.wins[i].rect;
            }
            self.edit = Some((ed, t));
            unsafe {
                let _ = SetFocus(Some(w.hwnd));
            }
            return;
        }
        let docs = pics.into_iter().map(|p| Doc::new(p.0)).collect();
        finish(docs, &self.cfg, &self.req, Self::mode_of(t), self.meta_of(t), self.at, self.white());
        self.done();
    }
    fn done(&mut self) {
        self.req.reply = None;
        if self.cfg.remember_settings {
            self.cfg.remember();
        }
        self.leave();
    }
    fn begin_record(&mut self, t: Target) {
        let target = match t {
            Target::Region(r) => record::Target::Area(r),
            Target::Full(FullScope::Current | FullScope::PerMonitor) => record::Target::Area(self.rect_of(Target::Full(FullScope::Current))),
            Target::Full(_) => record::Target::Area(self.mons.iter().fold(self.mons[0].rect, |r, m| r.union(&m.rect))),
            Target::Window(i) => record::Target::Window(self.wins[i].clone()),
        };
        let job = record::Job { target, cfg: self.cfg.clone(), meta: self.meta_of(t), mode: Self::mode_of(t) };
        if let Some(e) = record::problem(&job.cfg, matches!(t, Target::Window(_))) {
            self.error = e;
            return;
        }
        self.done();
        // Start after the overlay is gone.
        defer(move || record::start(job));
    }

    // ---- in-place editing ----
    fn act(&mut self, a: Act, w: &Rc<Window>) {
        let Some((ed, t)) = &mut self.edit else { return };
        let t = *t;
        ed.finish_text();
        let hdr = ed.hdr;
        match a {
            Act::Confirm | Act::Save | Act::Copy => {
                let doc = ed.doc.clone();
                let mut req = Request { save: self.req.save, copy: self.req.copy, path: self.req.path.clone(), reply: self.req.reply.clone(), ..Default::default() };
                if a == Act::Save {
                    (req.save, req.copy) = (Some(true), Some(false));
                } else if a == Act::Copy {
                    (req.save, req.copy) = (Some(false), Some(true));
                }
                finish(vec![doc], &self.cfg, &req, Self::mode_of(t), self.meta_of(t), self.at, hdr);
                self.done();
            }
            Act::Cancel => self.leave(),
            Act::Reselect => {
                self.edit = None;
                self.sel = Rect::default();
                self.theme = Theme::system();
            }
            Act::SaveAs | Act::ExportPdf => match ed.doc.render(hdr) {
                Ok(img) => {
                    let name = output::file_name(&self.cfg, &self.meta_of(t));
                    let h = w.hwnd.0 as isize;
                    let pdf_only = a == Act::ExportPdf;
                    defer(move || {
                        let pick = if pdf_only { output::ask_save_pdf(HWND(h as *mut _), &name) } else { output::ask_save(HWND(h as *mut _), &name, img.hdr.is_some()) };
                        let Some(pick) = pick else { return };
                        if pick.is_pdf() {
                            with_editor(h, |ed| ed.say(tr(if pick.pdf_ocr { "Saving searchable PDF..." } else { "Saving PDF..." })));
                            let ui = Remote::new();
                            crate::gfx::work(move || {
                                let r = output::write_pdf(&img, &pick.path, pick.pdf_ocr);
                                ui.run(move || match r {
                                    Ok(()) => cancel(),
                                    Err(e) => with_editor(h, |ed| ed.say(format!("{e:#}"))),
                                });
                            });
                            return;
                        }
                        match output::write(&img, &pick.path, hdr) {
                            Ok(()) => cancel(),
                            Err(e) => with_editor(h, |ed| ed.say(format!("{e:#}"))),
                        }
                    });
                }
                Err(e) => ed.say(format!("{e:#}")),
            },
            Act::Pin => match ed.doc.render(hdr) {
                Ok(img) => {
                    let d = ed.display().round_out().offset(self.origin.0, self.origin.1);
                    self.done();
                    defer(move || crate::pin::open(img, Some(d)));
                }
                Err(e) => ed.say(format!("{e:#}")),
            },
            Act::Print => match ed.doc.render(None).and_then(|i| output::print(&i)) {
                Ok(()) => self.done(),
                Err(e) => ed.say(format!("{e:#}")),
            },
            Act::Open => {
                self.leave();
                defer(crate::editwin::open_dialog);
            }
            Act::New => {
                self.leave();
                defer(crate::editwin::open_clipboard);
            }
            // Only editor windows have the button.
            Act::Add => {}
            Act::Scroll => {
                let r = self.sel;
                let hdr = monitor_of(&self.mons, r).clone();
                self.leaving = Some(Instant::now());
                defer(move || crate::scroll::start(r, hdr, -1.0));
            }
        }
    }
    /// Take the picture again after the user changed the area or the background.
    fn refresh(&mut self) {
        let Some((_, t)) = &self.edit else { return };
        let t = *t;
        match self.picture(t) {
            Ok(mut p) => {
                let (img, r) = p.swap_remove(0);
                let l = self.local(r);
                let (ed, _) = self.edit.as_mut().unwrap();
                let old = ed.home();
                ed.swap_base(img, Some(((l.x - old.0) as i32, (l.y - old.1) as i32)));
                ed.place((l.x, l.y));
                ed.hdr = if self.hdr { self.mons.iter().find_map(|m| m.hdr) } else { None };
            }
            Err(e) => self.error = format!("{e:#}"),
        }
    }
    /// The area can change only while the picture still has its first size and place.
    fn resizable(&self) -> Option<Rect> {
        match &self.edit {
            Some((ed, Target::Region(r))) if ed.zoom == 1.0 && ed.fx.is_none() && ed.live.is_none() && (ed.doc.base.w, ed.doc.base.h) == (r.w, r.h) && !ed.doc.backdrop.on => Some(*r),
            _ => None,
        }
    }
    /// The user is about to select an area, or draws it now.
    fn aiming(&self) -> bool {
        self.cfg.selection_guides && self.mode == Mode::Region && self.pending.is_none() && self.edit.is_none() && !self.ui.over() && self.leaving.is_none()
    }
    fn cycle_windows(&mut self, d: f32) {
        self.wheel += d;
        let n = self.wheel.trunc();
        if n == 0.0 {
            return;
        }
        self.wheel -= n;
        let m = self.mons.iter().find(|m| m.rect.has(self.at.0, self.at.1)).unwrap_or(&self.mons[self.active]);
        let list: Vec<usize> = self
            .wins
            .iter()
            .enumerate()
            .filter(|(_, w)| match self.cfg.window_wheel_scope {
                WheelScope::Workspace => !w.rect.intersect(&m.rect).empty(),
                WheelScope::UnderCursor => w.rect.has(self.at.0, self.at.1),
            })
            .map(|x| x.0)
            .collect();
        if list.len() < 2 {
            return;
        }
        let i = match &self.cycle {
            Some((l, i)) if *l == list => *i,
            _ => self.hovered().and_then(|h| list.iter().position(|x| *x == h)).unwrap_or(0),
        };
        let i = (i as i32 - n as i32).rem_euclid(list.len() as i32) as usize;
        self.cycle = Some((list, i));
        if self.pending.is_some() {
            self.pending = self.hovered().map(Target::Window);
        }
    }

    fn load_record_devices(&mut self) {
        if self.devices.0.is_empty() && self.devices.1.is_empty() {
            self.devices = crate::audio::devices();
        }
        if self.cameras_loaded {
            return;
        }
        self.cameras_loaded = true;
        if let Some(exe) = record::ffmpeg(&self.cfg) {
            let ui = Remote::new();
            std::thread::spawn(move || {
                let list = crate::camera::devices(&exe);
                ui.run(move || {
                    if let Some((w, v)) = CURRENT.with_borrow(|c| c.clone()) {
                        v.borrow_mut().cameras = list;
                        w.redraw();
                    }
                });
            });
        }
    }

    // ---- toolbar ----
    fn rows(&self) -> Vec<Vec<Ctl>> {
        let mut a = vec![Ctl::Mode(Mode::Fullscreen)];
        if !self.cfg.fusion_mode {
            a.extend([Ctl::Mode(Mode::Region), Ctl::Mode(Mode::Window)]);
        }
        a.push(Ctl::Gap);
        if self.record {
            // Single clean, focused recording bar: Camera (+ shape), Sound, Format, and More (...) for advanced options.
            if !record::animation(self.cfg.record_format) {
                a.push(Ctl::Sel("Camera"));
                if !self.cfg.record_camera.is_empty() && self.cfg.record_camera != "off" {
                    a.push(Ctl::CamShape);
                }
                a.push(Ctl::Sel("Sound"));
            }
            a.push(Ctl::Sel("Format"));
            a.push(Ctl::More);
        } else {
            if self.cfg.show_hdr_control && self.mons.iter().any(|m| m.hdr.is_some()) {
                a.push(Ctl::Range);
            }
            if self.mons.len() > 1 {
                a.push(Ctl::Sel("Full"));
            }
            a.push(Ctl::Only);
            if !self.cfg.window_only {
                a.push(Ctl::Sel("Bg"));
            }
        }
        a.push(Ctl::Gap);
        if self.req.pick.is_none() && self.req.reply.is_none() {
            a.push(Ctl::Record);
        }
        a.push(Ctl::Close);
        if self.pending.is_some() {
            a.push(Ctl::Ok);
        }
        vec![a]
    }
    /// Shown words and the current index of a drop-down.
    fn choices(&self, k: &str) -> (Vec<String>, usize) {
        fn all<T: Copy>(v: &[T], key: fn(T) -> &'static str) -> Vec<String> {
            v.iter().map(|x| tr(key(*x))).collect()
        }
        let c = &self.cfg;
        let device = |list: &[(String, String)], cur: &str, auto: bool| {
            let mut v = vec![];
            if auto {
                v.push(tr("Auto"));
            }
            v.push(tr("System default"));
            let base = v.len();
            v.extend(list.iter().map(|d| d.1.clone()));
            let i = match cur {
                "auto" => 0,
                "default" | "" => base - 1,
                id => list.iter().position(|d| d.0 == id).map_or(base - 1, |i| i + base),
            };
            (v, i)
        };
        match k {
            "Camera" => {
                let mut v = vec![tr("Off")];
                v.extend(self.cameras.iter().cloned());
                let cur = &c.record_camera;
                let i = if cur.is_empty() || cur == "off" {
                    0
                } else if let Some(pos) = self.cameras.iter().position(|n| n == cur) {
                    pos + 1
                } else {
                    v.push(cur.clone());
                    v.len() - 1
                };
                (v, i)
            }
            "Full" => (all(FullScope::ALL, FullScope::key), c.fullscreen_scope.index()),
            "Bg" => (all(WindowBg::ALL, WindowBg::key), c.window_background.index()),
            "Codec" => (all(Codec::ALL, Codec::key), c.record_codec.index()),
            "Format" => (all(Format::ALL, Format::key), c.record_format.index()),
            "FPS" => {
                let v = c.fps_options();
                let i = v.iter().position(|f| *f == c.record_fps).unwrap_or(0);
                (v.iter().map(|f| f.to_string()).collect(), i)
            }
            "Duration" => (DURATIONS.iter().map(|d| if *d == 0 { tr("unlimited") } else { format!("{d}s") }).collect(), DURATIONS.iter().position(|d| *d == c.record_max_seconds).unwrap_or(0)),
            "Backend" => (all(Backend::ALL, Backend::key), c.record_window_backend.index()),
            "Sound" => (["Off", "System", "Microphone", "Mix"].iter().map(|s| tr(s)).collect(), c.record_audio.index()),
            "Source" => device(&self.devices.0, &c.record_audio_output, true),
            "Mic" => device(&self.devices.1, &c.record_audio_input, false),
            "Mix" => (["Manual", "Auto balance", "Voice priority"].iter().map(|s| tr(s)).collect(), c.record_audio_mix.index()),
            _ => (["Auto", "Always on", "Always off"].iter().map(|s| tr(s)).collect(), [-1, 1, 0].iter().position(|v| *v == c.record_audio_echo_cancellation).unwrap_or(0)),
        }
    }
    fn set_choice(&mut self, k: &str, i: usize) {
        let c = &mut self.cfg;
        self.error.clear();
        match k {
            "Camera" => {
                c.record_camera = if i == 0 {
                    "off".into()
                } else if let Some(name) = self.cameras.get(i - 1) {
                    name.clone()
                } else {
                    c.record_camera.clone()
                };
            }
            "Full" => c.fullscreen_scope = FullScope::ALL[i],
            "Bg" => {
                c.window_background = WindowBg::ALL[i];
                if self.record {
                    let clear = c.window_background == WindowBg::Transparent;
                    // Follow the background with a format that can store it.
                    if clear && !record::has_alpha(c.record_format) {
                        (c.record_format, c.record_codec) = (c.record_transparent_format, c.record_transparent_codec);
                    }
                }
            }
            "Codec" => c.record_codec = Codec::ALL[i],
            "Format" => {
                c.record_format = Format::ALL[i];
                if matches!(c.record_format, Format::Gif | Format::Apng | Format::Webp) && c.record_max_seconds == 0 {
                    c.record_max_seconds = 5;
                }
            }
            "FPS" => c.record_fps = c.fps_options()[i],
            "Duration" => c.record_max_seconds = DURATIONS[i],
            "Backend" => c.record_window_backend = Backend::ALL[i],
            "Sound" => c.record_audio = Sound::ALL[i],
            "Source" => c.record_audio_output = match i { 0 => "auto".into(), 1 => "default".into(), i => self.devices.0[i - 2].0.clone() },
            "Mic" => c.record_audio_input = match i { 0 => "default".into(), i => self.devices.1[i - 1].0.clone() },
            "Mix" => c.record_audio_mix = MixPreset::ALL[i],
            _ => c.record_audio_echo_cancellation = [-1, 1, 0][i],
        }
        if self.edit.is_some() {
            self.refresh();
        }
    }
    fn width(&self, g: &Gpu, c: Ctl) -> f32 {
        match c {
            Ctl::Mode(_) | Ctl::Record | Ctl::Close | Ctl::Ok | Ctl::More => 38.0,
            Ctl::CamShape => {
                let lbl = match self.cfg.record_camera_shape {
                    CameraShape::Circle => tr("Circle"),
                    CameraShape::Rounded => tr("Rounded"),
                    CameraShape::Phone => tr("Phone"),
                };
                g.measure(&lbl, &ui_font(12.5)).0 + 20.0
            }
            Ctl::Gap => 9.0,
            Ctl::Range => 104.0,
            Ctl::Only => g.measure(&tr("App only"), &ui_font(13.0)).0 + 52.0,
            Ctl::Sel(k) => {
                let (v, i) = self.choices(k);
                let max_w = if k == "Camera" { 190.0 } else { 180.0 };
                (g.measure(&tr(k), &ui_font(13.0)).0 + g.measure(&v[i], &ui_font(13.0)).0 + 38.0).min(max_w)
            }
        }
    }
    fn toolbar(&mut self, ui: &mut Ui, c: &Canvas, a: f32, w: &Rc<Window>) {
        let s = self.scale;
        let t = self.theme;
        let m = self.local(self.mons[self.active].rect);
        let m = RectF::new(m.x / s, m.y / s, m.w / s, m.h / s);
        let rows = self.rows();
        let lens: Vec<f32> = rows.iter().map(|r| r.iter().map(|x| self.width(c.gpu, *x) + 2.0).sum::<f32>()).collect();
        let note = if !self.error.is_empty() {
            self.error.clone()
        } else if self.record {
            record::problem(&self.cfg, matches!(self.aim(), Some(Target::Window(_)))).unwrap_or_default()
        } else {
            String::new()
        };
        let nw = if note.is_empty() { 0.0 } else { (c.gpu.measure(&note, &ui_font(12.0)).0 + 8.0).min(m.w - 60.0) };
        let pw = lens.iter().copied().fold(nw, f32::max) + 14.0;
        let ph = rows.len() as f32 * 38.0 + 8.0 + if nw > 0.0 { 24.0 } else { 0.0 };
        let pw = ui.anim_to(id("bar w"), pw);
        let ph = ui.anim_to(id("bar h"), ph);
        let r = RectF::new(m.cx() - pw / 2.0, m.b() - ph - 64.0 + (1.0 - a) * 8.0, pw, ph);
        let mut did: Option<Ctl> = None;
        let mut chosen = None;
        c.layer(a, None, || {
            ui.panel(c, r, &t);
            for (n, (row, len)) in rows.iter().zip(&lens).enumerate() {
                let y = r.y + 4.0 + n as f32 * 38.0;
                let mut x = r.cx() - len / 2.0 + 1.0;
                for k in row {
                    let q = RectF::new(x, y + 1.0, self.width(c.gpu, *k), 36.0);
                    x += q.w + 2.0;
                    match *k {
                        Ctl::Gap => c.fill(RectF::new(q.cx(), q.y + 9.0, 1.0, 18.0), t.border),
                        Ctl::Mode(m) => {
                            let (i, l) = match m {
                                Mode::Fullscreen => ("screenshot_monitor", "Fullscreen"),
                                Mode::Region => ("select_all", "Region"),
                                Mode::Window => ("select_window", "Window"),
                            };
                            if ui.icon(c, q, &t, i, 0.0, self.mode == m, true, &tr(l)) {
                                did = Some(*k);
                            }
                        }
                        Ctl::CamShape => {
                            let lbl = match self.cfg.record_camera_shape {
                                CameraShape::Circle => tr("Circle"),
                                CameraShape::Rounded => tr("Rounded"),
                                CameraShape::Phone => tr("Phone"),
                            };
                            let br = RectF::new(q.x, q.y + 4.0, q.w, 28.0);
                            c.rrect(br, 6.0, alpha(t.hover, 0.7));
                            c.frame(br.inset(0.5), 5.5, 1.0, t.border);
                            if ui.button(c, br, &t, &lbl, false, true) {
                                self.cfg.record_camera_shape = match self.cfg.record_camera_shape {
                                    CameraShape::Circle => CameraShape::Rounded,
                                    CameraShape::Rounded => CameraShape::Phone,
                                    CameraShape::Phone => CameraShape::Circle,
                                };
                            }
                        }
                        Ctl::More => {
                            if ui.icon(c, q, &t, "tune", 0.0, self.rec_more, true, &tr("Recording options")) {
                                self.rec_more = !self.rec_more;
                            }
                        }
                        Ctl::Record => {
                            if ui.icon(c, q, &t, "radio_button_checked", 0.0, self.record, true, &tr("Record")) {
                                did = Some(*k);
                            }
                        }
                        Ctl::Close => {
                            if ui.icon(c, q, &t, "close", 0.0, false, true, &tr("Cancel")) {
                                did = Some(*k);
                            }
                        }
                        Ctl::Ok => {
                            if ui.icon(c, q, &t, "check", 0.0, false, true, &tr("Capture")) {
                                did = Some(*k);
                            }
                        }
                        Ctl::Range => self.range(ui, c, q),
                        Ctl::Only => {
                            ui.toggle(c, q.inset(4.0), &t, &tr("App only"), &mut self.cfg.window_only);
                        }
                        Ctl::Sel(k) => {
                            let (items, cur) = self.choices(k);
                            if let Some(i) = ui.select(c, RectF::new(q.x, q.y + 4.0, q.w, 28.0), &t, k, &tr(k), &items, cur, m) {
                                chosen = Some((k, i));
                            }
                        }
                    }
                }
            }
            if nw > 0.0 {
                c.text(&note, RectF::new(r.x + 8.0, r.b() - 28.0, r.w - 16.0, 22.0), &ui_font(12.0), if t.dark { rgb(0xf5b84c) } else { rgb(0x9a5b00) }, Align::Center);
            }

            // Clean floating "Recording options" popover tucked away unless requested.
            if self.record && self.rec_more {
                if let Some(ch) = self.draw_rec_more(ui, c, r, m) {
                    chosen = Some(ch);
                }
            }
        });
        if let Some((k, i)) = chosen {
            self.set_choice(k, i);
        }
        match did {
            Some(Ctl::Mode(Mode::Fullscreen)) if self.cfg.fusion_mode || self.mode == Mode::Fullscreen => {
                self.pending = None;
                self.choose(Target::Full(self.cfg.fullscreen_scope), w);
            }
            Some(Ctl::Mode(m)) => {
                self.mode = m;
                self.pending = None;
                self.cycle = None;
            }
            Some(Ctl::Record) => {
                self.record = !self.record;
                self.rec_more = false;
                self.error.clear();
                if self.record {
                    self.load_record_devices();
                }
            }
            Some(Ctl::Close) => self.leave(),
            Some(Ctl::Ok) => {
                if let Some(t) = self.pending {
                    self.take(t, w);
                }
            }
            _ => {}
        }
    }

    fn draw_rec_more(&mut self, ui: &mut Ui, c: &Canvas, bar: RectF, bounds: RectF) -> Option<(&'static str, usize)> {
        let t = self.theme;
        let s = self.cfg.record_audio;
        let has_cam = !self.cfg.record_camera.is_empty() && self.cfg.record_camera != "off" && !record::animation(self.cfg.record_format);
        let mut audio_rows = 0usize;
        if !record::animation(self.cfg.record_format) {
            if matches!(s, Sound::System | Sound::Mix) { audio_rows += 1; }
            if matches!(s, Sound::Microphone | Sound::Mix) { audio_rows += 2; } // Mic + AEC
            if s == Sound::Mix { audio_rows += 1; }
            if matches!(s, Sound::System | Sound::Microphone) || (s == Sound::Mix && self.cfg.record_audio_mix == MixPreset::Manual) {
                audio_rows += if s == Sound::Mix { 2 } else { 1 };
            }
        }
        let pop_w = 316.0;
        let mut pop_h = 16.0 + 20.0 + 4.0 * 32.0 + 2.0 * 28.0 + 8.0; // Video section + 4 selects + 2 toggles
        if self.mons.len() > 1 {
            pop_h += 32.0;
        }
        if audio_rows > 0 {
            pop_h += 28.0 + audio_rows as f32 * 32.0;
        }
        if has_cam {
            pop_h += 58.0;
        }
        let px = (bar.cx() - pop_w * 0.5).clamp(bounds.x + 12.0, (bounds.r() - pop_w - 12.0).max(bounds.x + 12.0));
        let py = (bar.y - pop_h - 10.0).max(bounds.y + 12.0);
        let pop = RectF::new(px, py, pop_w, pop_h);
        ui.panel(c, pop, &t);

        let x = pop.x + 14.0;
        let w = pop.w - 28.0;
        let mut y = pop.y + 12.0;
        let mut chosen = None;

        c.text(&tr("Video"), RectF::new(x, y, w, 18.0), &ui_bold(12.0), t.muted, Align::Left);
        y += 22.0;

        for k in ["FPS", "Codec", "Duration", "Bg"] {
            let (items, cur) = self.choices(k);
            let sr = RectF::new(x, y, w, 28.0);
            c.rrect(sr, 6.0, alpha(t.hover, 0.55));
            c.frame(sr.inset(0.5), 5.5, 1.0, alpha(t.border, 0.8));
            if let Some(i) = ui.select(c, sr, &t, k, &tr(k), &items, cur, bounds) {
                chosen = Some((k, i));
            }
            y += 32.0;
        }
        if self.mons.len() > 1 {
            let (items, cur) = self.choices("Full");
            let sr = RectF::new(x, y, w, 28.0);
            c.rrect(sr, 6.0, alpha(t.hover, 0.55));
            c.frame(sr.inset(0.5), 5.5, 1.0, alpha(t.border, 0.8));
            if let Some(i) = ui.select(c, sr, &t, "Full", &tr("Full"), &items, cur, bounds) {
                chosen = Some(("Full", i));
            }
            y += 32.0;
        }
        ui.toggle(c, RectF::new(x, y, w, 26.0), &t, &tr("Include cursor"), &mut self.cfg.include_cursor);
        y += 28.0;
        ui.toggle(c, RectF::new(x, y, w, 26.0), &t, &tr("Track clicks & smooth cursor"), &mut self.cfg.record_track_clicks);
        y += 30.0;

        if audio_rows > 0 {
            c.fill(RectF::new(x, y, w, 1.0), t.border);
            y += 8.0;
            c.text(&tr("Audio"), RectF::new(x, y, w, 18.0), &ui_bold(12.0), t.muted, Align::Left);
            y += 22.0;
            for (show, k) in [
                (matches!(s, Sound::System | Sound::Mix), "Source"),
                (matches!(s, Sound::Microphone | Sound::Mix), "Mic"),
                (s == Sound::Mix, "Mix"),
                (matches!(s, Sound::Microphone | Sound::Mix), "AEC"),
            ] {
                if !show {
                    continue;
                }
                let (items, cur) = self.choices(k);
                let sr = RectF::new(x, y, w, 28.0);
                c.rrect(sr, 6.0, alpha(t.hover, 0.55));
                c.frame(sr.inset(0.5), 5.5, 1.0, alpha(t.border, 0.8));
                if let Some(i) = ui.select(c, sr, &t, k, &tr(k), &items, cur, bounds) {
                    chosen = Some((k, i));
                }
                y += 32.0;
            }
            if matches!(s, Sound::System) || (s == Sound::Mix && self.cfg.record_audio_mix == MixPreset::Manual) {
                let mut f = self.cfg.record_audio_system_gain as f32;
                ui.slider(c, RectF::new(x, y, w, 28.0), &t, &tr("System"), &mut f, -61.0, 24.0, 1.0);
                self.cfg.record_audio_system_gain = f as i32;
                y += 32.0;
            }
            if matches!(s, Sound::Microphone) || (s == Sound::Mix && self.cfg.record_audio_mix == MixPreset::Manual) {
                let mut f = self.cfg.record_audio_mic_gain as f32;
                ui.slider(c, RectF::new(x, y, w, 28.0), &t, &tr("Microphone"), &mut f, -61.0, 24.0, 1.0);
                self.cfg.record_audio_mic_gain = f as i32;
                y += 32.0;
            }
        }

        if has_cam {
            c.fill(RectF::new(x, y, w, 1.0), t.border);
            y += 8.0;
            c.text(&tr("Camera"), RectF::new(x, y, w, 18.0), &ui_bold(12.0), t.muted, Align::Left);
            y += 22.0;
            ui.toggle(c, RectF::new(x, y, w, 26.0), &t, &tr("Mirror camera"), &mut self.cfg.record_camera_mirror);
        }

        chosen
    }
    fn range(&mut self, ui: &mut Ui, c: &Canvas, q: RectF) {
        let t = self.theme;
        let b = RectF::new(q.x + 1.0, q.y + 3.0, q.w - 2.0, 30.0);
        c.frame(b, 7.0, 1.0, t.border);
        let h = b.w / 2.0;
        let was = self.hdr;
        if ui.button(c, RectF::new(b.x, b.y, h, b.h).inset(2.0), &t, "SDR", !self.hdr, true) {
            self.hdr = false;
        }
        if ui.button(c, RectF::new(b.x + h, b.y, h, b.h).inset(2.0), &t, "HDR", self.hdr, true) {
            self.hdr = true;
        }
        if was != self.hdr && self.edit.is_some() {
            self.refresh();
        }
    }

    fn paint_edit(&mut self, c: &Canvas, a: f32, w: &Rc<Window>) -> bool {
        let s = self.scale;
        let area = self.local(monitor_of(&self.mons, self.sel).rect);
        let window = matches!(self.edit, Some((_, Target::Window(_))));
        let range = self.cfg.show_hdr_control && self.mons.iter().any(|m| m.hdr.is_some());
        let ow = if window { self.width(c.gpu, Ctl::Only) } else { 0.0 };
        let bw = if window && !self.cfg.window_only { self.width(c.gpu, Ctl::Sel("Bg")) } else { 0.0 };
        let sw = ow + bw;
        let mut flip = false;
        let aw = sw + if range { 106.0 } else { 0.0 };
        let grip = self.resizable();
        let Some((mut ed, t)) = self.edit.take() else { return false };
        ed.area = area;
        ed.accessory = if aw > 0.0 { (aw + 8.0, 40.0) } else { (0.0, 0.0) };
        let mut again = false;
        let mut ui = std::mem::take(&mut self.ui);
        let mut chosen = None;
        c.layer(a, None, || {
            again = ed.paint_canvas(c, s);
            let d = ed.display();
            // The frame follows the round corners of an app.
            let round = window && self.cfg.window_only && ed.doc.base.at(0, 0)[3] == 0;
            c.frame(d.inset(-s), if round { 10.0 * s } else { 0.0 }, 2.0 * s, alpha(rgb(0xffffff), 230.0 / 255.0));
            if let Some(r) = grip {
                handles(c, self.local(r), s);
            }
            again |= ui.frame(c, s, |ui, c| {
                ed.paint_ui(ui, c, w);
                if aw > 0.0 {
                    let p = ed.accessory_at;
                    ui.panel(c, p, &self.theme);
                    let mut x = p.x + 4.0;
                    if range {
                        self.range(ui, c, RectF::new(x, p.y + 2.0, 104.0, 36.0));
                        x += 106.0;
                    }
                    if window {
                        flip = ui.toggle(c, RectF::new(x + 4.0, p.y + 6.0, ow - 8.0, 28.0), &self.theme, &tr("App only"), &mut self.cfg.window_only);
                    }
                    if bw > 0.0 {
                        let (items, cur) = self.choices("Bg");
                        let b = RectF::new(area.x / s, area.y / s, area.w / s, area.h / s);
                        chosen = ui.select(c, RectF::new(x + ow, p.y + 6.0, bw, 28.0), &self.theme, "Bg", &tr("Bg"), &items, cur, b);
                    }
                }
            });
        });
        self.theme = ed.theme;
        self.ui = ui;
        let hdr = ed.hdr.is_some();
        let acts = std::mem::take(&mut ed.acts);
        self.edit = Some((ed, t));
        if let Some(i) = chosen {
            self.set_choice("Bg", i);
        } else if flip || hdr != self.hdr {
            self.refresh();
        }
        for x in acts {
            self.act(x, w);
        }
        again
    }
    fn size_label(&self, c: &Canvas, r: RectF, bounds: RectF) {
        let s = self.scale;
        let f = Font { size: 12.0 * s, ..ui_font(12.0) };
        let txt = format!("{:.0} × {:.0}", r.w, r.h);
        let (tw, _) = c.gpu.measure(&txt, &f);
        let (bw, bh) = (tw + 14.0 * s, 22.0 * s);
        let y = if r.y - bh - 6.0 * s > bounds.y { r.y - bh - 6.0 * s } else { r.y + 6.0 * s };
        let b = RectF::new(r.x.clamp(bounds.x + 4.0, bounds.r() - bw - 4.0), y, bw, bh);
        c.rrect(b, 5.0 * s, alpha(rgb(0x141416), 0.86));
        c.text(&txt, b, &f, rgb(0xf4f4f5), Align::Center);
    }
}
const DURATIONS: [u32; 11] = [0, 3, 5, 10, 15, 30, 60, 120, 300, 600, 1800];
fn handles(c: &Canvas, r: RectF, s: f32) {
    for (x, y) in [(r.x, r.y), (r.cx(), r.y), (r.r(), r.y), (r.r(), r.cy()), (r.r(), r.b()), (r.cx(), r.b()), (r.x, r.b()), (r.x, r.cy())] {
        c.circle((x, y), 5.0 * s, alpha(rgb(0), 0.45));
        c.circle((x, y), 4.0 * s, rgb(0xffffff));
    }
}
impl View for Overlay {
    fn paint(&mut self, c: &Canvas, w: &Rc<Window>) -> bool {
        if self.bitmaps.len() != self.shots.len() {
            self.bitmaps = self.shots.iter().filter_map(|i| c.gpu.upload(i, c.hdr).ok()).collect();
        }
        let s = self.scale;
        let mut a = ease(self.born.elapsed().as_secs_f32() / 0.1);
        let mut again = a < 1.0;
        if let Some(l) = self.leaving {
            let k = ease(l.elapsed().as_secs_f32() / 0.1);
            a = a.min(1.0 - k);
            again = true;
            if k >= 1.0 {
                CURRENT.set(None);
                w.close();
                return false;
            }
        }
        let all = self.local(self.area());
        if self.leaving.is_none() {
            for (m, b) in self.mons.iter().zip(&self.bitmaps) {
                c.bitmap(b, self.local(m.rect), None, 1.0, false);
            }
        }
        let dim = alpha(rgb(0), a * 80.0 / 255.0);
        if self.edit.is_some() {
            c.fill(all, dim);
            return self.paint_edit(c, a, w) || again;
        }
        let aim = self.aim().filter(|_| !self.ui.over() || self.pending.is_some());
        let rad = |i: usize| self.wins[i].radius;
        let hole = aim.map(|t| {
            let r = self.local(self.rect_of(t));
            c.rrect_geometry(r, if let Target::Window(i) = t { rad(i) } else { 0.0 })
        });
        c.fill_outside(all, hole.as_slice(), dim);
        let ink = |v: f32| alpha(rgb(0xffffff), a * v / 255.0);
        c.clip(all, || {
            let showing = self.fusion() || self.mode == Mode::Window;
            if showing && !matches!(aim, Some(Target::Region(_))) {
                if let Some(Target::Window(i)) = aim.filter(|t| matches!(t, Target::Window(i) if self.covered(*i))) {
                    if let Some(p) = self.views.get(&self.wins[i].hwnd) {
                        let r = self.local(self.wins[i].rect);
                        let g = c.rrect_geometry(r, rad(i));
                        c.layer(a, Some(&g), || c.image(p, RectF::new(r.x, r.y, p.w as f32, p.h as f32), 1.0));
                    }
                }
                for (i, win) in self.wins.iter().enumerate() {
                    if aim != Some(Target::Window(i)) && !self.covered(i) {
                        c.frame(self.local(win.rect).inset(0.5 * s), rad(i), s, ink(110.0));
                    }
                }
            }
            match aim {
                Some(Target::Window(i)) => {
                    let (v, n) = if self.cycle.is_some() { (245.0, 3.0) } else { (210.0, 2.0) };
                    c.frame(self.local(self.wins[i].rect).inset(-n * s / 2.0), rad(i) + n * s / 2.0, n * s, ink(v));
                }
                Some(t) => {
                    let r = self.local(self.rect_of(t));
                    let inside = matches!(t, Target::Full(_));
                    c.frame(r.inset(if inside { s } else { -s }), 0.0, 2.0 * s, ink(230.0));
                    if let Target::Region(_) = t {
                        self.size_label(c, r, self.local(self.mons[self.active].rect));
                        if self.pending.is_some() {
                            handles(c, r, s);
                        }
                    }
                }
                None => {}
            }
            // Full-length guides through the pointer.
            if self.aiming() && self.drag.is_none() {
                let p = ((self.at.0 - self.origin.0) as f32 + 0.5, (self.at.1 - self.origin.1) as f32 + 0.5);
                let m = self.local(self.mons.iter().find(|m| m.rect.has(self.at.0, self.at.1)).unwrap_or(&self.mons[self.active]).rect);
                // Dashes run from the pointer to the edges, with a gap for the cross.
                let gap = 18.0 * s;
                for (to, len) in [((-1.0, 0.0), p.0 - m.x), ((1.0, 0.0), m.r() - p.0), ((0.0, -1.0), p.1 - m.y), ((0.0, 1.0), m.b() - p.1)] {
                    let mut d = gap;
                    while d < len {
                        let e = (d + 4.0 * s).min(len);
                        c.line((p.0 + to.0 * d, p.1 + to.1 * d), (p.0 + to.0 * e, p.1 + to.1 * e), 1.5 * s, alpha(rgb(0x8e8e93), a));
                        d += 10.0 * s;
                    }
                }
            }
        });
        // Keep the toolbar out of the way of a drag.
        let mut ui = std::mem::take(&mut self.ui);
        again |= ui.frame(c, s, |ui, c| {
            let k = ui.anim(id("bar seen"), (self.drag.is_none() || self.pending.is_some()) as u32 as f32, 90.0);
            if k > 0.0 {
                self.toolbar(ui, c, a * k, w);
            }
        });
        self.ui = ui;
        self.look_ahead();
        again
    }
    fn event(&mut self, ev: Ev, w: &Rc<Window>) {
        if self.leaving.is_some() {
            return;
        }
        if let Ev::Move(p) = ev {
            self.at = (p.0 as i32 + self.origin.0, p.1 as i32 + self.origin.1);
            if self.cfg.overlay_scope == OverlayScope::Focus && self.drag.is_none() && self.edit.is_none() {
                if let Some(i) = self.mons.iter().position(|m| m.rect.has(self.at.0, self.at.1)) {
                    self.active = i;
                    self.scale = self.mons[i].scale;
                }
            }
        }
        w.redraw();
        let used = self.ui.event(&ev, self.scale);
        if self.edit.is_some() {
            return self.event_edit(ev, used, w);
        }
        if used && !matches!(ev, Ev::Up(_)) {
            return;
        }
        let lim = self.area();
        match ev {
            Ev::Close => self.leave(),
            Ev::Down(Btn::Right) => self.leave(),
            Ev::Down(Btn::Left) => {
                self.error.clear();
                match (self.pending, self.mode) {
                    (Some(Target::Region(r)), _) => {
                        self.drag = Some((edge_at(r, self.at, self.scale), self.at, r));
                    }
                    (Some(Target::Window(_)), _) | (None, Mode::Region) => {
                        self.sel = Rect::default();
                        self.drag = Some((0, clamp_to(self.at, lim), Rect::default()));
                    }
                    (None, Mode::Window) => self.drag = None,
                    _ => {}
                }
            }
            Ev::Move(_) => {
                if let Some((e, from, old)) = self.drag {
                    self.sel = dragged(e, from, old, self.at, lim);
                    if valid(self.sel) {
                        self.cycle = None;
                        if self.pending.is_some() {
                            self.pending = Some(Target::Region(self.sel));
                        }
                    }
                } else if let Some((list, i)) = &self.cycle {
                    // Leaving the wheel-selected window returns to the pointer.
                    if !self.wins[list[*i]].rect.has(self.at.0, self.at.1) && self.pending.is_none() {
                        self.cycle = None;
                    }
                }
            }
            Ev::Up(Btn::Left) => {
                let drag = self.drag.take();
                if let (Some(_), true) = (drag, valid(self.sel)) {
                    if self.pending.is_some() {
                        self.pending = Some(Target::Region(self.sel));
                    } else {
                        self.choose(Target::Region(self.sel), w);
                    }
                    return;
                }
                if used {
                    return;
                }
                match (self.pending, self.mode) {
                    (Some(Target::Window(_)), _) => {
                        self.cycle = None;
                        self.pending = self.hovered().map(Target::Window);
                    }
                    (Some(Target::Region(_)), _) => self.pending = None,
                    (Some(_), _) => {}
                    (None, Mode::Fullscreen) => self.choose(Target::Full(self.cfg.fullscreen_scope), w),
                    (None, Mode::Window) => {
                        if let Some(i) = self.hovered() {
                            self.choose(Target::Window(i), w);
                        }
                    }
                    (None, Mode::Region) if self.cfg.fusion_mode && drag.is_some() => {
                        let t = self.hovered().map_or(Target::Full(FullScope::Current), Target::Window);
                        self.choose(t, w);
                    }
                    _ => {}
                }
            }
            Ev::Wheel(_, d) if self.cfg.window_wheel_scroll && self.drag.is_none() && (self.fusion() || self.mode == Mode::Window) && !matches!(self.pending, Some(Target::Region(_))) => self.cycle_windows(d),
            Ev::Key(VK_ESCAPE) => {
                if self.ui.popup != 0 {
                    self.ui.popup = 0;
                } else {
                    self.leave()
                }
            }
            // The whole screen, as in ShareX.
            Ev::Key(k @ (VK_SPACE | VK_OEM_3)) if self.drag.is_none() => {
                self.choose(Target::Full(if k == VK_SPACE { self.cfg.fullscreen_scope } else { FullScope::Current }), w);
            }
            Ev::Key(VK_RETURN) => {
                self.drag = None;
                if let Some(t) = self.aim() {
                    self.choose(t, w);
                }
            }
            Ev::Key(k @ (VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN)) => {
                let n = if shift() { 10 } else { 1 };
                let (dx, dy) = match k { VK_LEFT => (-n, 0), VK_RIGHT => (n, 0), VK_UP => (0, -n), _ => (0, n) };
                match self.pending {
                    Some(Target::Region(r)) => {
                        // Ctrl changes the size, a plain arrow moves.
                        let q = if ctrl() { Rect::new(r.x, r.y, (r.w + dx).max(5), (r.h + dy).max(5)) } else { r.offset(dx, dy) }.intersect(&lim);
                        self.sel = q;
                        self.pending = Some(Target::Region(q));
                    }
                    _ => unsafe {
                        let p = cursor_pos();
                        let _ = SetCursorPos(p.0 + dx, p.1 + dy);
                    },
                }
            }
            _ => {}
        }
    }
    fn cursor(&self) -> PCWSTR {
        if self.ui.over() {
            return self.ui.cursor();
        }
        if let Some((ed, _)) = &self.edit {
            return match self.drag.map(|d| d.0).or(self.resizable().map(|r| edge_at(r, self.at, self.scale)).filter(|e| *e != 0 && *e != 16)) {
                Some(e) => edge_cursor(e),
                None => ed.cursor(),
            };
        }
        match (self.pending, self.mode) {
            (Some(Target::Region(r)), _) => edge_cursor(self.drag.map_or_else(|| edge_at(r, self.at, self.scale), |d| d.0)),
            _ => IDC_ARROW,
        }
    }
    fn own_cursor(&self) -> Option<HCURSOR> {
        self.aiming().then(|| cross_cursor(self.scale)).flatten()
    }
    fn editor(&mut self) -> Option<&mut Editor> {
        self.edit.as_mut().map(|e| &mut e.0)
    }
}
impl Overlay {
    fn event_edit(&mut self, ev: Ev, used: bool, w: &Rc<Window>) {
        let lim = self.area();
        if let Some((e, from, old)) = self.drag {
            match ev {
                Ev::Move(_) => {
                    let r = dragged(e, from, old, self.at, lim);
                    if valid(r) && r != self.sel {
                        self.sel = r;
                        self.edit.as_mut().unwrap().1 = Target::Region(r);
                        self.refresh();
                    }
                }
                Ev::Up(Btn::Left) => self.drag = None,
                _ => {}
            }
            return;
        }
        if !used {
            if let (Ev::Down(Btn::Left), Some(r)) = (&ev, self.resizable()) {
                let e = edge_at(r, self.at, self.scale);
                if e != 0 && e != 16 {
                    self.drag = Some((e, self.at, r));
                    return;
                }
            }
        }
        let s = self.scale;
        let Some((ed, _)) = &mut self.edit else { return };
        match ev {
            Ev::Close => return self.leave(),
            _ if !used || matches!(ev, Ev::Up(_)) => ed.event(&ev, s),
            _ => {}
        }
        let acts = std::mem::take(&mut self.edit.as_mut().unwrap().0.acts);
        for x in acts {
            self.act(x, w);
        }
    }
}
