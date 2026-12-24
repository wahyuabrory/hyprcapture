//! Small pop-up menus in the app's own style.
use crate::capture::monitors;
use crate::gfx::*;
use crate::img::Rect;
use crate::ui::*;
use crate::win::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub struct Item {
    icon: &'static str,
    label: String,
    hint: String,
    on: bool,
    act: Option<Box<dyn FnOnce()>>,
}
pub fn item(icon: &'static str, label: &str, hint: &str, act: impl FnOnce() + 'static) -> Item {
    Item { icon, label: crate::i18n::tr(label), hint: hint.into(), on: true, act: Some(Box::new(act)) }
}
pub fn line() -> Item {
    Item { icon: "", label: String::new(), hint: String::new(), on: false, act: None }
}
impl Item {
    pub fn when(mut self, on: bool) -> Item {
        self.on = on;
        self
    }
}
struct Menu {
    items: Vec<Item>,
    ui: Ui,
    theme: Theme,
    born: Instant,
    cur: usize,
    scale: f32,
    closing: bool,
}
impl Menu {
    fn run(&mut self, i: usize, w: &Rc<Window>) {
        if self.closing || !self.items[i].on {
            return;
        }
        if let Some(a) = self.items[i].act.take() {
            self.closing = true;
            w.close();
            defer(a);
        }
    }
    fn step(&mut self, d: i32) {
        let n = self.items.len() as i32;
        let mut i = self.cur as i32;
        for _ in 0..n {
            i = (i + d).rem_euclid(n);
            if self.items[i as usize].on {
                break;
            }
        }
        self.cur = i as usize;
    }
}
fn height(i: &Item) -> f32 {
    if i.label.is_empty() { 9.0 } else { 30.0 }
}
impl View for Menu {
    fn paint(&mut self, c: &Canvas, w: &Rc<Window>) -> bool {
        let t = self.theme;
        let k = ease(self.born.elapsed().as_secs_f32() / 0.12);
        let (ww, wh) = (w.size.get().0 as f32 / self.scale, w.size.get().1 as f32 / self.scale);
        let mut pick = None;
        let mut ui = std::mem::take(&mut self.ui);
        let a = ui.frame(c, self.scale, |ui, c| {
            c.layer(k, None, || {
                let r = RectF::new(0.0, (1.0 - k) * 4.0, ww, wh);
                ui.panel(c, r, &t);
                let mut y = r.y + 5.0;
                for (i, it) in self.items.iter().enumerate() {
                    let h = height(it);
                    if it.label.is_empty() {
                        c.fill(RectF::new(10.0, y + 4.0, ww - 20.0, 1.0), t.border);
                    } else {
                        let r = RectF::new(5.0, y, ww - 10.0, h - 1.0);
                        if self.cur == i {
                            c.rrect(r, 5.0, t.hover);
                        }
                        if ui.row(c, r, &t, Some(it.icon), &it.label, &it.hint, false, it.on) {
                            pick = Some(i);
                        }
                    }
                    y += h;
                }
            });
        });
        self.ui = ui;
        if let Some(i) = pick {
            self.run(i, w);
        }
        a || k < 1.0
    }
    fn event(&mut self, ev: Ev, w: &Rc<Window>) {
        self.ui.event(&ev, self.scale);
        match ev {
            Ev::Focus(false) | Ev::Key(VK_ESCAPE) if !self.closing => {
                self.closing = true;
                w.close();
            }
            Ev::Key(VK_DOWN) => self.step(1),
            Ev::Key(VK_UP) => self.step(-1),
            Ev::Key(VK_RETURN) if self.cur < self.items.len() => self.run(self.cur, w),
            Ev::Move(_) => self.cur = usize::MAX,
            _ => {}
        }
        if self.cur == usize::MAX {
            self.cur = self.items.len();
        }
        w.redraw();
    }
}
/// Open next to a desktop position, inside the monitor.
pub fn open(at: (i32, i32), items: Vec<Item>) {
    let mons = monitors();
    let Some(m) = mons.iter().find(|m| m.rect.has(at.0, at.1)).or(mons.first()) else { return };
    let g = gpu();
    let wide = items.iter().map(|i| g.measure(&i.label, &ui_font(13.0)).0 + g.measure(&i.hint, &ui_font(12.0)).0).fold(120.0, f32::max) + 76.0;
    let high: f32 = items.iter().map(height).sum::<f32>() + 10.0;
    let (w, h) = ((wide * m.scale) as i32, (high * m.scale) as i32);
    let x = at.0.min(m.work.r() - w).max(m.work.x);
    let y = if at.1 + h > m.work.b() { at.1 - h } else { at.1 }.max(m.work.y);
    let n = items.len();
    let v = Menu { items, ui: Ui::default(), theme: Theme::system(), born: Instant::now(), cur: n, scale: m.scale, closing: false };
    match Window::open(Options { title: "HyprCapture menu", rect: Rect::new(x, y, w, h), style: WS_POPUP, ex: WS_EX_TOPMOST | WS_EX_TOOLWINDOW, hdr: m.hdr }, Rc::new(RefCell::new(v))) {
        Ok(w) => {
            w.exclude_from_capture();
            w.show(true)
        }
        Err(e) => crate::log(&format!("menu: {e:#}")),
    }
}
