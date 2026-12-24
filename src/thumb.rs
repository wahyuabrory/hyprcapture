//! The result thumbnail in the corner of the screen.
use crate::capture::{cursor_pos, monitors};
use crate::config::*;
use crate::gfx::*;
use crate::i18n::tr;
use crate::img::{Image, Rect};
use crate::menu;
use crate::output::{self, Done};
use crate::ui::*;
use crate::win::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::IDataObject;
use windows::Win32::System::Ole::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::HSTRING;

const SPACE: f32 = 40.0;
const SWIPE_CLOSE: f32 = 120.0;
const SWIPE_DELETE: f32 = 90.0;

#[derive(Clone, Copy, PartialEq)]
enum Leave {
    Close,
    Delete,
}
struct Thumb {
    done: Done,
    cfg: Config,
    /// The card in window pixels.
    card: RectF,
    scale: f32,
    born: Instant,
    leave: Option<(Instant, Leave)>,
    hover: bool,
    since: Instant,
    down: Option<P>,
    mouse: P,
    swipe: P,
    swiped: Instant,
    lift: f32,
    /// Recording progress: None is an ordinary picture.
    progress: Option<Progress>,
    video: bool,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Progress {
    Unknown,
    Part(f32),
    Failed,
}
thread_local!(static OPEN: RefCell<Vec<isize>> = const { RefCell::new(vec![]) });

pub fn show(done: Done, at: (i32, i32), cfg: Config) {
    open(done, at, cfg, None, false);
}
/// A finished or converting recording. Returns the window handle.
pub fn show_video(img: Image, path: PathBuf, at: (i32, i32), cfg: Config, p: Option<Progress>) -> isize {
    open(Done { img, path: Some(path), copied: false, before: Default::default() }, at, cfg, p, true)
}
thread_local!(static VIEWS: RefCell<Vec<(isize, Rc<RefCell<Thumb>>)>> = const { RefCell::new(vec![]) });
/// Update the ring. None means the file is complete.
pub fn progress(h: isize, p: Option<Progress>) {
    VIEWS.with_borrow(|v| {
        if let Some((_, t)) = v.iter().find(|v| v.0 == h) {
            let mut t = t.borrow_mut();
            t.progress = p;
            t.since = Instant::now();
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::InvalidateRect(Some(HWND(h as *mut _)), None, false);
            }
        }
    });
}
fn open(done: Done, at: (i32, i32), cfg: Config, progress: Option<Progress>, video: bool) -> isize {
    // One thumbnail at a time, as in the original.
    OPEN.with_borrow_mut(|o| {
        o.drain(..).for_each(|h| unsafe {
            let _ = DestroyWindow(HWND(h as *mut _));
        })
    });
    let mons = monitors();
    let m = match cfg.thumbnail_monitor.as_str() {
        "active" | "" => mons.iter().find(|m| m.rect.has(at.0, at.1)),
        "primary" => mons.iter().find(|m| m.primary),
        n => mons.iter().find(|m| m.name.ends_with(n)),
    };
    let Some(m) = m.or(mons.first()) else { return 0 };
    let s = m.scale;
    let (iw, ih) = (done.img.w as f32, done.img.h as f32);
    let k = (cfg.thumbnail_max_width as f32 * s / iw).min(cfg.thumbnail_max_height as f32 * s / ih).min(1.0);
    let (cw, ch) = ((iw * k).max(48.0 * s).round(), (ih * k).max(36.0 * s).round());
    let pad = SPACE * s;
    let (w, h) = (cw + pad * 2.0 + SWIPE_CLOSE * s, ch + pad * 2.0 + SWIPE_DELETE * s);
    let g = cfg.thumbnail_margin as f32 * s;
    let left = matches!(cfg.thumbnail_position, Corner::TopLeft | Corner::BottomLeft);
    let top = matches!(cfg.thumbnail_position, Corner::TopLeft | Corner::TopRight);
    let x = if left { m.work.x as f32 + g } else { m.work.r() as f32 - g - cw } - pad;
    let y = if top { m.work.y as f32 + g } else { m.work.b() as f32 - g - ch } - pad;
    let v = Rc::new(RefCell::new(Thumb {
        done,
        cfg,
        card: RectF::new(pad, pad, cw, ch),
        scale: s,
        born: Instant::now(),
        leave: None,
        hover: false,
        since: Instant::now(),
        down: None,
        mouse: (-1.0, -1.0),
        swipe: (0.0, 0.0),
        swiped: Instant::now(),
        lift: 0.0,
        progress,
        video,
    }));
    let o = Options {
        title: "HyprCapture thumbnail",
        rect: Rect::new(x as i32, y as i32, w as i32, h as i32),
        style: WS_POPUP,
        ex: WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        hdr: m.hdr,
    };
    match Window::open(o, v.clone()) {
        Ok(w) => {
            w.exclude_from_capture();
            // Only the card takes the mouse.
            clip_to(&w, RectF::new(pad, pad, cw, ch));
            w.show(false);
            w.timer(1, 100);
            let h = w.hwnd.0 as isize;
            OPEN.with_borrow_mut(|o| o.push(h));
            VIEWS.with_borrow_mut(|o| {
                o.clear();
                o.push((h, v));
            });
            h
        }
        Err(e) => {
            crate::log(&format!("thumbnail: {e:#}"));
            0
        }
    }
}
/// Limit the window to a rectangle, so clicks beside it reach other programs.
fn clip_to(w: &Window, r: RectF) {
    unsafe {
        let r = r.round_out();
        let g = windows::Win32::Graphics::Gdi::CreateRectRgn(r.x, r.y, r.r(), r.b());
        windows::Win32::Graphics::Gdi::SetWindowRgn(w.hwnd, Some(g), false);
    }
}
impl Thumb {
    fn close(&mut self, how: Leave, w: &Rc<Window>) {
        if self.leave.is_none() {
            self.leave = Some((Instant::now(), how));
            let all = RectF::new(0.0, 0.0, w.size.get().0 as f32, w.size.get().1 as f32);
            clip_to(w, all);
            w.redraw();
        }
    }
    fn delete(&mut self) {
        if let Some(p) = &self.done.path {
            if let Err(e) = output::recycle(p) {
                return crate::log(&format!("delete: {e:#}"));
            }
        }
        if self.done.copied {
            if let Err(e) = self.done.before.restore() {
                crate::log(&format!("clipboard restore: {e:#}"));
            }
        }
    }
    fn drag_out(&self, w: &Rc<Window>) {
        let path = self.done.path.clone();
        let img = self.done.img.clone();
        let sdr = self.cfg.hdr_drag_format == HdrShare::Sdr;
        let h = w.hwnd.0 as isize;
        // DoDragDrop runs its own message loop, so no view can stay borrowed.
        defer(move || {
            let p = match path.filter(|p| !(sdr && p.extension().is_some_and(|e| e == "heic"))) {
                Some(p) => p,
                None => {
                    let p = std::env::temp_dir().join("Screenshot.png");
                    if let Err(e) = img.sdr().save(&p) {
                        return crate::log(&format!("drag: {e:#}"));
                    }
                    p
                }
            };
            unsafe {
                let r = (|| {
                    let i: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(p.as_path()), None)?;
                    let d: IDataObject = i.BindToHandler(None, &BHID_DataObject)?;
                    SHDoDragDrop(Some(HWND(h as *mut _)), &d, None, DROPEFFECT_COPY)
                })();
                if let Err(e) = r {
                    crate::log(&format!("drag: {e}"));
                }
            }
        });
    }
    fn context(&self, w: &Rc<Window>) {
        let h = w.hwnd.0 as isize;
        let has = self.done.path.is_some();
        let p = self.done.path.clone().unwrap_or_default();
        let img = self.done.img.clone();
        let ready = self.progress.is_none();
        let shut = move || unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        };
        let at = |f: fn(&std::path::Path)| {
            let p = p.clone();
            move || f(&p)
        };
        let (i1, i2, i3, i4) = (img.clone(), img.clone(), img.clone(), img);
        let (p1, p2) = (p.clone(), p.clone());
        let mut v = vec![menu::item("file_open", "Open", "", at(output::open_path)).when(has && ready), menu::item("folder_open", "Open with", "", at(output::open_with)).when(has && ready)];
        if self.video {
            let p = p.clone();
            v.push(menu::item("edit", "Edit", "", move || {
                shut();
                crate::vidwin::open(p);
            }).when(ready));
            v.push(menu::item("content_copy", "Copy file", "", move || {
                if let Err(e) = crate::clip::set_file(&p1) {
                    crate::log(&format!("{e:#}"));
                }
            }).when(ready));
        } else {
            let cfg = self.cfg.clone();
            v.push(menu::item("edit", "Edit", "", move || {
                shut();
                crate::editwin::open(i1, Some(p2));
            }));
            v.push(menu::item("content_copy", "Copy image", "", move || {
                if let Err(e) = crate::clip::set_image(&i2.sdr(), Some(&p1).filter(|p| p.exists()).map(|p| p.as_path())) {
                    crate::log(&format!("{e:#}"));
                }
            }));
            v.push(menu::item("push_pin", "Pin", "", move || {
                shut();
                crate::pin::open(i3, None);
            }));
            v.push(menu::item("save", "Save", "", move || {
                let r = output_path(&cfg.save_dir, &cfg.filename_template, "png", &Meta::default());
                if let Err(e) = output::write(&i4, &r, None) {
                    output::toast(&tr("Could not save the image. Check the output directory and try again."), &format!("{e:#}"), None);
                }
            }).when(!has));
        }
        v.push(menu::item("search", "Show in folder", "", at(output::show_in_folder)).when(has && ready));
        v.push(menu::line());
        let me = HWND(h as *mut _);
        v.push(menu::item("delete", "Delete", "", move || unsafe {
            let _ = PostMessageW(Some(me), WM_TIMER, WPARAM(9), LPARAM(0));
        }).when(has && ready));
        v.push(menu::item("close", "Close", "", shut));
        let at = cursor_pos();
        defer(move || menu::open(at, v));
    }
}
impl View for Thumb {
    fn paint(&mut self, c: &Canvas, w: &Rc<Window>) -> bool {
        let s = self.scale;
        let anim = self.cfg.thumbnail_animation;
        let t = |d: Instant, ms: f32| if anim { ease(d.elapsed().as_secs_f32() * 1000.0 / ms) } else { 1.0 };
        let enter = t(self.born, 220.0);
        let mut again = enter < 1.0;
        // The card returns when a swipe stops before its limit.
        let idle = self.swiped.elapsed().as_millis() as f32;
        if self.leave.is_none() && idle > 120.0 && (self.swipe.0 != 0.0 || self.swipe.1 != 0.0) {
            let k = ((idle - 120.0) / 180.0).min(1.0);
            self.swipe = (self.swipe.0 * (1.0 - k), self.swipe.1 * (1.0 - k));
            if k >= 1.0 {
                self.swipe = (0.0, 0.0);
            }
        }
        again |= self.swipe != (0.0, 0.0);
        let left = matches!(self.cfg.thumbnail_position, Corner::TopLeft | Corner::BottomLeft);
        let mut off = (self.swipe.0 + (1.0 - enter) * 28.0 * s * if left { -1.0 } else { 1.0 }, self.swipe.1);
        let mut a = enter * self.cfg.thumbnail_opacity as f32 / 100.0;
        if let Some((at, how)) = self.leave {
            let k = t(at, 180.0);
            match how {
                Leave::Close => off.0 += k * 60.0 * s * if left { -1.0 } else { 1.0 },
                Leave::Delete => off.1 += k * 60.0 * s,
            }
            a *= 1.0 - k;
            again = k < 1.0;
            if k >= 1.0 {
                w.close();
            }
        }
        let goal = (self.hover && self.leave.is_none()) as u32 as f32;
        if self.lift != goal {
            self.lift = if self.lift < goal { (self.lift + 0.14).min(1.0) } else { (self.lift - 0.14).max(0.0) };
            again = true;
        }
        let r = self.card.offset(off.0, off.1);
        let rad = self.cfg.thumbnail_rounding as f32 * s;
        c.layer(a.clamp(0.0, 1.0), None, || {
            let g = c.rrect_geometry(r, rad);
            c.layer(1.0, Some(&g), || {
                c.fill(r, rgb(0x1c1c1e));
                let i = &self.done.img;
                let k = (r.w / i.w as f32).min(r.h / i.h as f32);
                let (iw, ih) = (i.w as f32 * k, i.h as f32 * k);
                c.image(i, RectF::new(r.cx() - iw / 2.0, r.cy() - ih / 2.0, iw, ih), 1.0);
                if self.lift > 0.0 {
                    c.fill(r, alpha(rgb(0), 0.18 * ease(self.lift)));
                }
                if let Some(p) = self.progress {
                    c.fill(r, alpha(rgb(0), 0.5));
                    let q = 22.0 * s;
                    c.ring(r.center(), q, 4.0 * s, alpha(rgb(0xffffff), 0.25));
                    match p {
                        Progress::Failed => c.text(&tr("Failed"), r, &ui_bold(13.0 * s), rgb(0xffffff), Align::Center),
                        Progress::Unknown | Progress::Part(_) => {
                            let (from, to) = match p {
                                Progress::Part(v) => (0.0, v.clamp(0.01, 0.999)),
                                _ => {
                                    let t = self.born.elapsed().as_secs_f32() * 0.9;
                                    (t, t + 0.25)
                                }
                            };
                            let n = 40;
                            let at = |k: f32| {
                                let (sn, cs) = ((from + (to - from) * k) * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2).sin_cos();
                                (r.cx() + cs * q, r.cy() + sn * q)
                            };
                            let seg: Vec<Seg> = (1..=n).map(|i| Seg::Line(at(i as f32 / n as f32))).collect();
                            c.stroke_geo(&c.geometry(at(0.0), &seg, false), 4.0 * s, 0, false, rgb(0xffffff));
                            if let Progress::Part(v) = p {
                                c.text(&format!("{:.0}%", v * 100.0), r, &ui_bold(12.0 * s), rgb(0xffffff), Align::Center);
                            }
                        }
                    }
                } else if self.video {
                    let p = r.center();
                    c.circle(p, 18.0 * s, alpha(rgb(0), 0.55));
                    c.fill_geo(&c.geometry((p.0 - 5.0 * s, p.1 - 8.0 * s), &[Seg::Line((p.0 + 9.0 * s, p.1)), Seg::Line((p.0 - 5.0 * s, p.1 + 8.0 * s))], true), rgb(0xffffff));
                }
            });
            let bw = self.cfg.thumbnail_border_size as f32 * s;
            if bw > 0.0 {
                let col = parse_color(&self.cfg.thumbnail_border_color).unwrap_or(alpha(rgb(0xffffff), 0.28));
                c.frame(r.inset(bw / 2.0), (rad - bw / 2.0).max(0.0), bw, col);
            }
        });
        again || matches!(self.progress, Some(Progress::Unknown | Progress::Part(_)))
    }
    fn event(&mut self, ev: Ev, w: &Rc<Window>) {
        match ev {
            Ev::Move(p) => {
                self.mouse = p;
                self.hover = true;
                if let Some(d) = self.down {
                    if (p.0 - d.0).hypot(p.1 - d.1) > 6.0 * self.scale && self.progress.is_none() {
                        self.down = None;
                        self.drag_out(w);
                    }
                }
                w.redraw();
            }
            Ev::Leave => {
                self.hover = false;
                self.since = Instant::now();
                w.redraw();
            }
            Ev::Down(Btn::Left) => self.down = Some(self.mouse),
            Ev::Up(Btn::Left) => {
                if self.down.take().is_some() && self.progress.is_none() {
                    match &self.done.path {
                        Some(p) if self.video => {
                            let p = p.clone();
                            defer(move || crate::vidwin::open(p));
                        }
                        Some(p) => output::open_path(p),
                        None => {
                            let i = self.done.img.clone();
                            defer(move || crate::editwin::open(i, None));
                        }
                    }
                    self.close(Leave::Close, w);
                }
            }
            Ev::Up(Btn::Right) => self.context(w),
            Ev::Wheel(dx, dy) if self.leave.is_none() => {
                // A touchpad sends small steps. Follow the finger until a limit.
                self.swipe.0 = (self.swipe.0 + dx * 60.0 * self.scale).max(0.0);
                self.swipe.1 = (self.swipe.1 - dy * 60.0 * self.scale).max(0.0);
                self.swiped = Instant::now();
                clip_to(w, RectF::new(0.0, 0.0, w.size.get().0 as f32, w.size.get().1 as f32));
                if self.swipe.0 > SWIPE_CLOSE * self.scale && self.swipe.0 > self.swipe.1 {
                    self.close(Leave::Close, w);
                } else if self.swipe.1 > SWIPE_DELETE * self.scale && self.progress.is_none() && self.done.path.is_some() {
                    self.close(Leave::Delete, w);
                    self.delete();
                }
                w.redraw();
            }
            Ev::Timer(1) => {
                let ms = self.cfg.thumbnail_timeout_ms;
                if ms > 0 && !self.hover && self.progress.is_none_or(|p| p == Progress::Failed) && self.since.elapsed().as_millis() as u32 > ms {
                    self.close(Leave::Close, w);
                }
                if self.swipe != (0.0, 0.0) {
                    w.redraw();
                }
            }
            Ev::Timer(9) => {
                self.close(Leave::Delete, w);
                self.delete();
            }
            Ev::Close => self.close(Leave::Close, w),
            _ => {}
        }
    }
    fn cursor(&self) -> windows::core::PCWSTR {
        IDC_HAND
    }
}
