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
    pressed: Option<usize>,
    scale: f32,
    closing: bool,
}
impl Menu {
    fn hit(&self, p: P) -> Option<usize> {
        let (x, y) = (p.0 / self.scale, p.1 / self.scale);
        if x < 0.0 {
            return None;
        }
        let mut cy = 5.0;
        for (i, it) in self.items.iter().enumerate() {
            let h = height(it);
            if !it.label.is_empty() && it.on && y >= cy && y < cy + h {
                return Some(i);
            }
            cy += h;
        }
        None
    }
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
    fn paint(&mut self, c: &Canvas, _w: &Rc<Window>) -> bool {
        let t = self.theme;
        let k = ease(self.born.elapsed().as_secs_f32() / 0.10);
        let (ww, wh) = (_w.size.get().0 as f32 / self.scale, _w.size.get().1 as f32 / self.scale);
        let mut ui = std::mem::take(&mut self.ui);
        let a = ui.frame(c, self.scale, |ui, c| {
            c.layer(k, None, || {
                let r = RectF::new(0.0, 0.0, ww, wh);
                ui.panel(c, r, &t);
                let mut y = 5.0;
                for (i, it) in self.items.iter().enumerate() {
                    let h = height(it);
                    if it.label.is_empty() {
                        c.fill(RectF::new(10.0, y + 4.0, ww - 20.0, 1.0), t.border);
                    } else {
                        let rr = RectF::new(5.0, y, ww - 10.0, h - 1.0);
                        let key = id(("menu_row", i));
                        let hot = it.on && (rr.has(ui.mouse) || self.cur == i);
                        let hl = ui.anim(key, hot as u32 as f32, 70.0);
                        if hl > 0.01 {
                            c.rrect(rr, 5.0, alpha(t.hover, hl));
                        }
                        if self.pressed == Some(i) {
                            c.rrect(rr, 5.0, t.selected);
                        }
                        let a = if it.on { 1.0 } else { 0.35 };
                        let mut x = rr.x + 10.0;
                        if !it.icon.is_empty() {
                            c.icon(it.icon, RectF::new(rr.x + 6.0, rr.y, 20.0, rr.h), 17.0, 0.0, alpha(t.ink, a));
                            x += 24.0;
                        }
                        c.text(&it.label, RectF::new(x, rr.y, rr.r() - x - 8.0, rr.h), &ui_font(13.0), alpha(t.ink, a), Align::Left);
                        if !it.hint.is_empty() {
                            c.text(&it.hint, RectF::new(rr.x, rr.y, rr.w - 10.0, rr.h), &ui_font(12.0), alpha(t.muted, a), Align::Right);
                        }
                    }
                    y += h;
                }
            });
        });
        self.ui = ui;
        a || k < 1.0
    }
    fn event(&mut self, ev: Ev, w: &Rc<Window>) {
        self.ui.event(&ev, self.scale);
        match ev {
            Ev::Move(p) => {
                self.cur = self.hit(p).unwrap_or(self.items.len());
            }
            Ev::Down(Btn::Left) => {
                // Direct hit-test on mouse down (never lost to fast touchpad taps or first-frame layout).
                self.pressed = self.hit((self.ui.mouse.0 * self.scale, self.ui.mouse.1 * self.scale));
            }
            Ev::Up(Btn::Left) => {
                let over = self.hit((self.ui.mouse.0 * self.scale, self.ui.mouse.1 * self.scale));
                let target = self.pressed.take().filter(|&p| over == Some(p)).or(over);
                if let Some(i) = target {
                    self.run(i, w);
                    return;
                }
            }
            Ev::Focus(false) | Ev::Key(VK_ESCAPE) if !self.closing => {
                self.closing = true;
                w.close();
            }
            Ev::Key(VK_DOWN) => self.step(1),
            Ev::Key(VK_UP) => self.step(-1),
            Ev::Key(VK_RETURN) if self.cur < self.items.len() => self.run(self.cur, w),
            _ => {}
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
    let v = Menu { items, ui: Ui::default(), theme: Theme::system(), born: Instant::now(), cur: n, pressed: None, scale: m.scale, closing: false };
    match Window::open(Options { title: "HyprCapture menu", rect: Rect::new(x, y, w, h), style: WS_POPUP, ex: WS_EX_TOPMOST | WS_EX_TOOLWINDOW, hdr: m.hdr }, Rc::new(RefCell::new(v))) {
        Ok(w) => {
            w.exclude_from_capture();
            w.show(true)
        }
        Err(e) => crate::log(&format!("menu: {e:#}")),
    }
}
