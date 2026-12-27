//! A picture that stays above other windows.
use crate::capture::{cursor_pos, monitors};
use crate::gfx::*;
use crate::img::{Image, Rect};
use crate::menu;
use crate::output;
use crate::ui::*;
use crate::win::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

struct Pin {
    img: Image,
    zoom: f32,
    /// Picture centre on the desktop.
    at: P,
    grab: Option<((i32, i32), P)>,
    ui: Ui,
    scale: f32,
    born: Instant,
    hover: bool,
    opacity: f32,
    bmp: Option<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>,
}
const EDGE: f32 = 1.0;
pub fn open(img: Image, at: Option<Rect>) {
    let mons = monitors();
    let c = at.map_or_else(cursor_pos, |r| (r.x + r.w / 2, r.y + r.h / 2));
    let Some(m) = mons.iter().find(|m| m.rect.has(c.0, c.1)).or(mons.first()) else { return };
    let (zoom, at) = match at {
        Some(r) => (r.w as f32 / img.w as f32, (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0)),
        None => ((m.work.w as f32 * 0.6 / img.w as f32).min(m.work.h as f32 * 0.6 / img.h as f32).min(1.0), RectF::from(m.work).center()),
    };
    let v = Pin { img, zoom, at, grab: None, ui: Ui::default(), scale: m.scale, born: Instant::now(), hover: false, opacity: 1.0, bmp: None };
    let r = v.rect();
    let o = Options { title: "HyprCapture pin", rect: r, style: WS_POPUP, ex: WS_EX_TOPMOST | WS_EX_TOOLWINDOW, hdr: m.hdr };
    match Window::open(o, Rc::new(RefCell::new(v))) {
        Ok(w) => w.show(true),
        Err(e) => crate::log(&format!("pin: {e:#}")),
    }
}
impl Pin {
    fn rect(&self) -> Rect {
        let (w, h) = ((self.img.w as f32 * self.zoom + 2.0 * EDGE).round().max(24.0), (self.img.h as f32 * self.zoom + 2.0 * EDGE).round().max(24.0));
        Rect::new((self.at.0 - w / 2.0).round() as i32, (self.at.1 - h / 2.0).round() as i32, w as i32, h as i32)
    }
    fn resize(&mut self, z: f32, w: &Rc<Window>) {
        let (sw, sh) = (self.img.w as f32, self.img.h as f32);
        let z = z.clamp((32.0 / sw.max(sh)).min(1.0), (12000.0 / sw.max(sh)).min(12.0));
        // Keep the point under the pointer.
        let c = cursor_pos();
        let k = z / self.zoom;
        self.at = (c.0 as f32 + (self.at.0 - c.0 as f32) * k, c.1 as f32 + (self.at.1 - c.1 as f32) * k);
        self.zoom = z;
        w.place(self.rect());
    }
}
impl View for Pin {
    fn paint(&mut self, c: &Canvas, w: &Rc<Window>) -> bool {
        let k = ease(self.born.elapsed().as_secs_f32() / 0.14);
        let (ww, wh) = (w.size.get().0 as f32, w.size.get().1 as f32);
        if self.bmp.is_none() {
            self.bmp = c.gpu.upload(&self.img, c.hdr).ok();
        }
        let mut shut = false;
        let mut ui = std::mem::take(&mut self.ui);
        let mut a = false;
        c.layer(k * self.opacity, None, || {
            if let Some(b) = &self.bmp {
                c.bitmap(b, RectF::new(EDGE, EDGE, ww - 2.0 * EDGE, wh - 2.0 * EDGE), None, 1.0, self.zoom != 1.0);
            }
            // A window with round corners has its own shape.
            if self.img.at(0, 0)[3] == 255 {
                c.frame(RectF::new(0.5, 0.5, ww - 1.0, wh - 1.0), 0.0, 1.0, alpha(rgb(0x8a8a90), 0.7));
            }
            a = ui.frame(c, self.scale, |ui, c| {
                let h = ui.enter(id("pin bar"), self.hover, 120.0);
                if h > 0.0 && ww / self.scale > 60.0 {
                    let r = RectF::new(ww / self.scale - 36.0, 8.0, 28.0, 28.0);
                    let t = Theme::system();
                    c.layer(h, None, || {
                        ui.panel(c, r, &t);
                        shut = ui.icon(c, r, &t, "close", 0.0, false, true, "");
                    });
                }
            });
        });
        self.ui = ui;
        if shut {
            w.close();
        }
        a || k < 1.0
    }
    fn event(&mut self, ev: Ev, w: &Rc<Window>) {
        let used = self.ui.event(&ev, self.scale);
        match ev {
            Ev::Move(_) => {
                self.hover = true;
                if let Some((from, at)) = self.grab {
                    let p = cursor_pos();
                    self.at = (at.0 + (p.0 - from.0) as f32, at.1 + (p.1 - from.1) as f32);
                    w.place(self.rect());
                }
            }
            Ev::Leave => self.hover = false,
            Ev::Down(Btn::Left) if !used => self.grab = Some((cursor_pos(), self.at)),
            Ev::Up(Btn::Left) => self.grab = None,
            Ev::Wheel(_, d) if ctrl() => self.opacity = (self.opacity + d * 0.1).clamp(0.2, 1.0),
            Ev::Wheel(_, d) => self.resize(self.zoom * 1.1f32.powf(d), w),
            Ev::Double if !used => {
                self.grab = None;
                self.resize(1.0, w)
            }
            Ev::Up(Btn::Right) => {
                let h = w.clone();
                let (a, b, e) = (self.img.clone(), self.img.clone(), self.img.clone());
                let own = w.hwnd.0 as isize;
                let hdr = w.hdr;
                let v = vec![
                    menu::item("content_copy", "Copy image", "Ctrl+C", move || {
                        let _ = crate::clip::set_image(&a.sdr(), None);
                    }),
                    menu::item("save", "Save as", "Ctrl+S", move || save(own, &b, hdr)),
                    menu::item("edit", "Edit", "", move || crate::editwin::open(e, None)),
                    menu::line(),
                    menu::item("close", "Close", "Esc", move || h.close()),
                ];
                let at = cursor_pos();
                defer(move || menu::open(at, v));
            }
            Ev::Key(VK_ESCAPE) | Ev::Close => w.close(),
            Ev::Key(VK_C) if ctrl() => {
                if let Err(e) = crate::clip::set_image(&self.img.sdr(), None) {
                    crate::log(&format!("{e:#}"));
                }
            }
            Ev::Key(VK_S) if ctrl() => {
                let (i, h, z) = (self.img.clone(), w.hwnd.0 as isize, w.hdr);
                defer(move || save(h, &i, z));
            }
            Ev::Key(VK_0) if ctrl() => self.resize(1.0, w),
            _ => {}
        }
        w.redraw();
    }
    fn cursor(&self) -> windows::core::PCWSTR {
        if self.ui.over() { IDC_ARROW } else { IDC_SIZEALL }
    }
}
fn save(owner: isize, img: &Image, hdr: Option<f32>) {
    let cfg = crate::config::Config::load().unwrap_or_default();
    let name = output::file_name(&cfg, &Default::default());
    if let Some(pick) = output::ask_save(windows::Win32::Foundation::HWND(owner as *mut _), &name, img.hdr.is_some()) {
        if pick.is_pdf() {
            let img = img.clone();
            crate::gfx::work(move || {
                if let Err(e) = output::write_pdf(&img, &pick.path, pick.pdf_ocr) {
                    output::toast(&crate::i18n::tr("Could not save the image. Check the output directory and try again."), &format!("{e:#}"), None);
                }
            });
            return;
        }
        if let Err(e) = output::write(img, &pick.path, hdr) {
            output::toast(&crate::i18n::tr("Could not save the image. Check the output directory and try again."), &format!("{e:#}"), None);
        }
    }
}
