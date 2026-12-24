//! The effects side panel: search, parameters, live preview.
use crate::doc::Doc;
use crate::fx::*;
use crate::gfx::*;
use crate::i18n::tr;
use crate::img::Image;
use crate::ui::*;
use std::sync::mpsc;

struct Job {
    serial: u64,
    img: Image,
    fx: &'static Fx,
    args: Vec<Val>,
}
pub struct FxPanel {
    fx: Option<(&'static Fx, Vec<Param>)>,
    vals: Vec<Val>,
    base: Option<Image>,
    tx: mpsc::Sender<Job>,
    rx: mpsc::Receiver<(u64, Image)>,
    serial: u64,
    done: u64,
    shown: Option<Image>,
    result: Option<Image>,
    apply: bool,
    color: Option<(usize, [f32; 3])>,
    filter: String,
    born: std::time::Instant,
}
const CATS: [&str; 10] = ["Color", "Transform", "Distort", "Blur", "Light", "Stylize", "Glitch", "Texture", "Border", "Drawing"];

impl FxPanel {
    pub fn new() -> Self {
        let (tx, jobs) = mpsc::channel::<Job>();
        let (out, rx) = mpsc::channel();
        std::thread::spawn(move || {
            com_init();
            while let Ok(mut j) = jobs.recv() {
                // Only the newest request matters.
                while let Ok(n) = jobs.try_recv() {
                    j = n;
                }
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| j.fx.apply(&j.img, &Args(j.args)))).unwrap_or_else(|_| {
                    crate::log(&format!("effect {} failed", j.fx.name));
                    j.img
                });
                if out.send((j.serial, r)).is_err() {
                    break;
                }
            }
        });
        Self {
            fx: None,
            vals: vec![],
            base: None,
            tx,
            rx,
            serial: 0,
            done: 0,
            shown: None,
            result: None,
            apply: false,
            color: None,
            filter: String::new(),
            born: std::time::Instant::now(),
        }
    }
    pub fn preview(&self) -> Option<&Image> {
        self.shown.as_ref()
    }
    pub fn take_result(&mut self) -> Option<Image> {
        let r = self.result.take();
        if r.is_some() {
            self.base = None;
            self.shown = None;
            self.fx = None;
        }
        r
    }
    fn send(&mut self) {
        if let (Some(b), Some((fx, _))) = (&self.base, &self.fx) {
            self.serial += 1;
            let _ = self.tx.send(Job { serial: self.serial, img: b.clone(), fx, args: self.vals.clone() });
        }
    }
    fn choose(&mut self, fx: &'static Fx, doc: &Doc) {
        if self.base.is_none() {
            match doc.render(None) {
                Ok(i) => self.base = Some(i),
                Err(e) => return crate::log(&format!("effects: {e:#}")),
            }
        }
        let p = fx.params();
        self.vals = p.iter().map(|p| p.def.clone()).collect();
        self.fx = Some((fx, p));
        self.color = None;
        self.send();
    }
    /// The chosen file goes to parameter `i`.
    pub fn set_file(&mut self, i: usize, path: String) {
        if let Some(v) = self.vals.get_mut(i) {
            *v = Val::T(path);
            self.send();
        }
    }
    /// Returns false when the user closes the panel.
    pub fn paint(&mut self, ui: &mut Ui, c: &Canvas, t: &Theme, area: RectF, doc: &Doc, ask_file: impl Fn(usize)) -> bool {
        while let Ok((s, i)) = self.rx.try_recv() {
            self.done = s;
            self.shown = Some(i);
        }
        let busy = self.done < self.serial;
        if busy {
            ui.animating = true;
        } else if self.apply {
            self.apply = false;
            self.result = self.shown.take();
        }
        let mut keep = true;
        let a = ease(self.born.elapsed().as_secs_f32() / 0.16);
        if a < 1.0 {
            ui.animating = true;
        }
        let w = 312.0;
        let p = RectF::new(area.r() - w - 12.0 + (1.0 - a) * 16.0, area.y + 12.0, w, (area.h - 24.0).min(760.0));
        c.layer(a, None, || {
            ui.panel(c, p, t);
            let close = RectF::new(p.r() - 38.0, p.y + 5.0, 32.0, 32.0);
            if ui.icon(c, close, t, "close", 0.0, false, true, &tr("Close")) {
                keep = false;
            }
            if self.fx.is_none() { self.list(ui, c, t, p, doc) } else { self.params(ui, c, t, p, busy, &ask_file) }
        });
        keep
    }
    fn list(&mut self, ui: &mut Ui, c: &Canvas, t: &Theme, p: RectF, doc: &Doc) {
        c.text(&tr("Effects"), RectF::new(p.x + 14.0, p.y + 5.0, 160.0, 32.0), &ui_bold(14.0), t.ink, Align::Left);
        let key = id("fx filter");
        if ui.focus == 0 && self.born.elapsed().as_millis() < 60 {
            ui.focus_field(key, "");
        }
        ui.field(c, RectF::new(p.x + 12.0, p.y + 42.0, p.w - 24.0, 30.0), t, key, &mut self.filter, &tr("Search effects"));
        let q = ui.field_text(key).map(str::to_string).unwrap_or(self.filter.clone()).to_lowercase();
        let area = RectF::new(p.x + 6.0, p.y + 80.0, p.w - 12.0, p.h - 88.0);
        // Headings and rows as one list of heights.
        let mut items: Vec<(Option<&'static Fx>, &str)> = vec![];
        for cat in CATS {
            let f: Vec<_> = all().filter(|f| f.cat == cat && (f.name.to_lowercase().contains(&q) || cat.to_lowercase().contains(&q))).collect();
            if !f.is_empty() {
                items.push((None, cat));
                items.extend(f.into_iter().map(|f| (Some(f), f.name)));
            }
        }
        let full = items.iter().map(|i| if i.0.is_some() { 28.0 } else { 34.0 }).sum();
        let off = ui.scroll_of(id("fx list"), area, full);
        let mut pick = None;
        c.clip(area, || {
            let mut y = area.y - off;
            for (f, name) in &items {
                let h = if f.is_some() { 28.0 } else { 34.0 };
                if y + h > area.y && y < area.b() {
                    match f {
                        None => c.text(&tr(name), RectF::new(area.x + 8.0, y + 6.0, area.w, 26.0), &ui_bold(12.0), t.muted, Align::Left),
                        Some(f) => {
                            if ui.row(c, RectF::new(area.x, y, area.w, 27.0), t, None, &tr(name), "", false, true) && area.has(ui.mouse) {
                                pick = Some(*f);
                            }
                        }
                    }
                }
                y += h;
            }
            if items.is_empty() {
                c.text(&tr("No effect has this name"), RectF::new(area.x, area.y + 20.0, area.w, 24.0), &ui_font(13.0), t.muted, Align::Center);
            }
        });
        if let Some(f) = pick {
            ui.focus = 0;
            self.choose(f, doc);
        }
    }
    fn params(&mut self, ui: &mut Ui, c: &Canvas, t: &Theme, p: RectF, busy: bool, ask_file: &impl Fn(usize)) {
        let Some((fx, params)) = self.fx.clone() else { return };
        if ui.icon(c, RectF::new(p.x + 6.0, p.y + 5.0, 32.0, 32.0), t, "keyboard_arrow_down", 90.0, false, true, &tr("Back")) {
            self.fx = None;
            self.shown = None;
            return;
        }
        c.text(&tr(fx.name), RectF::new(p.x + 42.0, p.y + 5.0, p.w - 84.0, 32.0), &ui_bold(14.0), t.ink, Align::Left);
        let area = RectF::new(p.x + 12.0, p.y + 44.0, p.w - 24.0, p.h - 44.0 - 50.0);
        let height = |i: usize, p: &Param| match &p.kind {
            Kind::Choice(c) => 26.0 + (c.len() as f32 / 2.0).ceil() * 28.0,
            Kind::Color if self.color.is_some_and(|c| c.0 == i) => 34.0 + 140.0,
            Kind::Text => 58.0,
            _ => 34.0,
        };
        let full: f32 = params.iter().enumerate().map(|(i, p)| height(i, p)).sum();
        // A slider under the pointer uses the wheel, so the list scrolls only when it must.
        let off = if full > area.h { ui.scroll_of(id((fx.name, "scroll")), area, full) } else { 0.0 };
        if full > area.h {
            ui.wheel = 0.0;
        }
        let old = self.vals.clone();
        let mut color = self.color;
        let heights: Vec<f32> = params.iter().enumerate().map(|(i, p)| height(i, p)).collect();
        let vals = &mut self.vals;
        c.clip(area, || {
            let mut y = area.y - off;
            for (i, q) in params.iter().enumerate() {
                let h = heights[i];
                if y + h > area.y && y < area.b() {
                    let r = RectF::new(area.x, y, area.w, 30.0);
                    match (&q.kind, &mut vals[i]) {
                        (Kind::Slider(lo, hi, step), Val::N(v)) => {
                            ui.slider(c, r, t, &tr(q.name), v, *lo, *hi, *step);
                        }
                        (Kind::Toggle, Val::N(v)) => {
                            let mut b = *v > 0.5;
                            if ui.toggle(c, r, t, &tr(q.name), &mut b) {
                                *v = b as i32 as f32;
                            }
                        }
                        (Kind::Choice(names), Val::N(v)) => {
                            ui.label(c, RectF::new(r.x, r.y, r.w, 24.0), t, &tr(q.name));
                            for (k, n) in names.iter().enumerate() {
                                let b = RectF::new(r.x + (k % 2) as f32 * r.w / 2.0, r.y + 24.0 + (k / 2) as f32 * 28.0, r.w / 2.0, 27.0).inset(1.0);
                                if ui.button(c, b, t, &tr(n), *v as usize == k, true) {
                                    *v = k as f32;
                                }
                            }
                        }
                        (Kind::Color, Val::C(v)) => {
                            ui.label(c, r, t, &tr(q.name));
                            let mut s = hex(*v);
                            if ui.field(c, RectF::new(r.r() - 126.0, r.y + 2.0, 88.0, 26.0), t, id((fx.name, i, "hex")), &mut s, "") {
                                if let Some(n) = parse_color(&s) {
                                    *v = n;
                                    color = color.map(|c| if c.0 == i { (i, rgb_hsv(n)) } else { c });
                                }
                            }
                            if ui.swatch(c, RectF::new(r.r() - 30.0, r.y, 30.0, 30.0), t, *v, color.is_some_and(|c| c.0 == i)) {
                                color = if color.is_some_and(|c| c.0 == i) { None } else { Some((i, rgb_hsv(*v))) };
                            }
                            if let Some((k, hsv)) = &mut color {
                                if *k == i && h > 60.0 {
                                    let mut a = v[3];
                                    if ui.color_field(c, RectF::new(r.x, r.y + 36.0, r.w, 130.0), hsv, &mut a, true) {
                                        *v = alpha(hsv_rgb(*hsv), a);
                                    }
                                }
                            }
                        }
                        (Kind::Text, Val::T(v)) => {
                            ui.label(c, RectF::new(r.x, r.y, r.w, 24.0), t, &tr(q.name));
                            ui.field(c, RectF::new(r.x, r.y + 25.0, r.w, 28.0), t, id((fx.name, i)), v, "");
                        }
                        (Kind::File, Val::T(v)) => {
                            ui.label(c, r, t, &tr(q.name));
                            let name = std::path::Path::new(v.as_str()).file_name().map_or(tr("Choose"), |n| n.to_string_lossy().to_string());
                            if ui.button(c, RectF::new(r.x + r.w * 0.4, r.y + 1.0, r.w * 0.6, 28.0), t, &name, !v.is_empty(), true) {
                                ask_file(i);
                            }
                        }
                        _ => {}
                    }
                }
                y += h;
            }
            if params.is_empty() {
                ui.label(c, RectF::new(area.x, area.y, area.w, 30.0), t, &tr("This effect has no settings"));
            }
        });
        self.color = color;
        if self.vals != old {
            self.send();
        }
        let y = p.b() - 42.0;
        if ui.button(c, RectF::new(p.x + 10.0, y, 90.0, 32.0), t, &tr("Reset"), false, !params.is_empty()) {
            self.vals = params.iter().map(|p| p.def.clone()).collect();
            self.color = None;
            self.send();
        }
        if ui.button(c, RectF::new(p.r() - 118.0, y, 108.0, 32.0), t, &tr(if busy { "Working" } else { "Apply" }), true, !self.apply) {
            self.apply = true;
            ui.animating = true;
        }
    }
}
