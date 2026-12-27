//! Immediate-mode widgets with HyprCapture's look: flat panels, hairlines, short eased motion.
use crate::gfx::*;
use crate::win::*;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::time::Instant;
use windows::core::BOOL;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;
use windows_numerics::Matrix3x2;

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub surface: Color,
    pub border: Color,
    pub ink: Color,
    pub muted: Color,
    pub hover: Color,
    pub selected: Color,
    pub accent: Color,
}
pub const RED: Color = rgb(0xd4303e);
static APP_THEME_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Set app-wide theme preference (0 = System, 1 = Light, 2 = Dark) so every window stays consistent.
pub fn set_app_theme(theme: crate::config::AppTheme) {
    let v = match theme {
        crate::config::AppTheme::System => 0,
        crate::config::AppTheme::Light => 1,
        crate::config::AppTheme::Dark => 2,
    };
    APP_THEME_MODE.store(v, std::sync::atomic::Ordering::Relaxed);
}
pub fn app_dark() -> bool {
    match APP_THEME_MODE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => system_dark(),
    }
}
impl Theme {
    pub fn new(dark: bool, accent: Color) -> Self {
        let (surface, ink) = if dark { (rgb(0x141416), rgb(0xf4f4f5)) } else { (rgb(0xffffff), rgb(0x18181b)) };
        Self {
            dark,
            surface,
            border: if dark { rgb(0x2a2a2f) } else { rgb(0xe4e4e7) },
            ink,
            muted: if dark { rgb(0x9a9aa3) } else { rgb(0x71717a) },
            hover: if dark { rgb(0x202025) } else { rgb(0xf4f4f5) },
            selected: if dark { rgb(0x28282e) } else { rgb(0xebebef) },
            accent,
        }
    }
    pub fn system() -> Self {
        Self::new(app_dark(), system_accent())
    }
}
pub fn system_dark() -> bool {
    !theme_light(windows::core::w!("AppsUseLightTheme"))
}
pub fn theme_light(name: windows::core::PCWSTR) -> bool {
    use windows::Win32::System::Registry::*;
    let (mut v, mut n) = (1u32, 4u32);
    unsafe {
        let _ = RegGetValueW(
            HKEY_CURRENT_USER,
            windows::core::w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            name,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut v as *mut u32).cast()),
            Some(&mut n),
        );
    }
    v != 0
}
pub fn system_accent() -> Color {
    use windows::UI::ViewManagement::*;
    UISettings::new()
        .and_then(|s| s.GetColorValue(UIColorType::Accent))
        .map(|c| rgb((c.R as u32) << 16 | (c.G as u32) << 8 | c.B as u32))
        .unwrap_or(rgb(0x3b82f6))
}

pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}
pub fn id(h: impl Hash) -> u64 {
    let mut d = DefaultHasher::new();
    h.hash(&mut d);
    d.finish().max(1)
}

#[derive(Clone, Default)]
pub struct Ui {
    pub mouse: P,
    pub scale: f32,
    down: bool,
    pressed: bool,
    released: bool,
    pub wheel: f32,
    pub active: u64,
    /// The text field with the keyboard.
    pub focus: u64,
    pub popup: u64,
    popup_open_frame: bool,
    anims: HashMap<u64, f32>,
    last: Option<Instant>,
    dt: f32,
    pub animating: bool,
    panels: Vec<RectF>,
    prev_panels: Vec<RectF>,
    tip: Option<(u64, String, RectF)>,
    tip_since: Option<(u64, Instant)>,
    edit: TextEdit,
    submit: bool,
    cancel_edit: bool,
    pub hand: bool,
    scroll: HashMap<u64, f32>,
    /// The open popup of the last frame. Controls below it do not react.
    shield: Option<RectF>,
    next_shield: Option<RectF>,
    in_popup: bool,
    pending_select: Option<(u64, RectF, Vec<String>, usize, RectF, Theme, f32, bool)>,
    picked_select: Option<(u64, usize)>,
}

impl Ui {
    /// Feed an event. True means the interface used it, so the canvas below must not.
    pub fn event(&mut self, ev: &Ev, scale: f32) -> bool {
        self.scale = scale;
        match ev {
            Ev::Move(p) => {
                self.mouse = (p.0 / scale, p.1 / scale);
                self.active != 0
            }
            Ev::Leave => {
                self.mouse = (-1e6, -1e6);
                false
            }
            Ev::Down(Btn::Left) => {
                let over = self.over();
                if over {
                    self.down = true;
                    self.pressed = true;
                } else {
                    self.focus = 0;
                }
                over
            }
            Ev::Double => self.over(),
            Ev::Down(_) => self.over(),
            Ev::Up(Btn::Left) => {
                let used = self.down;
                self.released |= self.down;
                self.down = false;
                used
            }
            Ev::Wheel(_, d) if self.over() => {
                self.wheel += d;
                true
            }
            Ev::Key(k) if self.focus != 0 => {
                match *k {
                    VK_RETURN => self.submit = true,
                    VK_ESCAPE => self.cancel_edit = true,
                    k => {
                        self.edit.key(k, false);
                    }
                }
                true
            }
            Ev::Char(ch) if self.focus != 0 => {
                self.edit.insert(&ch.to_string());
                true
            }
            _ => false,
        }
    }
    pub fn over(&self) -> bool {
        self.prev_panels.iter().any(|r| r.has(self.mouse))
    }
    /// Draw one frame of interface in device-independent units.
    pub fn frame(&mut self, c: &Canvas, scale: f32, f: impl FnOnce(&mut Ui, &Canvas)) -> bool {
        let now = Instant::now();
        self.dt = self.last.map_or(0.016, |l| (now - l).as_secs_f32()).min(0.05);
        self.last = Some(now);
        self.scale = scale;
        self.animating = false;
        self.hand = false;
        self.panels.clear();
        self.tip = None;
        self.popup_open_frame = false;
        self.shield = self.next_shield.take();
        let had_press = self.pressed;
        c.with(Matrix3x2::scale(scale, scale), || {
            f(self, c);
            if let Some((k, r, items, cur, bounds, t, o, open)) = self.pending_select.take() {
                self.draw_select_popup(c, k, r, &items, cur, bounds, &t, o, open);
            }
            self.draw_tip(c);
        });
        if had_press && !self.popup_open_frame && self.popup != 0 {
            // A press outside the open popup closes it.
            self.popup = 0;
            self.animating = true;
        }
        self.prev_panels = std::mem::take(&mut self.panels);
        self.pressed = false;
        if self.released {
            self.released = false;
            self.active = 0;
            self.animating = true;
        }
        self.wheel = 0.0;
        self.submit = false;
        self.cancel_edit = false;
        let a = self.animating;
        if !a {
            self.last = None;
        }
        a
    }
    /// Ease a value towards `to`. `ms` is the full travel time.
    pub fn anim(&mut self, key: u64, to: f32, ms: f32) -> f32 {
        let step = self.dt * 1000.0 / ms;
        let v = self.anims.entry(key).or_insert(to);
        *v = if *v < to { (*v + step).min(to) } else { (*v - step).max(to) };
        if *v != to {
            self.animating = true;
        }
        ease(*v)
    }
    /// Like `anim`, but it starts at zero when the key is new.
    pub fn enter(&mut self, key: u64, on: bool, ms: f32) -> f32 {
        self.anims.entry(key).or_insert(0.0);
        self.anim(key, on as u32 as f32, ms)
    }
    /// Ease a size in pixels towards `to`; it starts at `to` when the key is new.
    pub fn anim_to(&mut self, key: u64, to: f32) -> f32 {
        let v = self.anims.entry(key).or_insert(to);
        *v += (to - *v) * (1.0 - (-self.dt * 28.0).exp());
        if (*v - to).abs() < 0.5 {
            *v = to;
        } else {
            self.animating = true;
        }
        *v
    }

    fn hot(&self, r: RectF) -> bool {
        r.has(self.mouse) && (self.active == 0 || self.down || self.released) && (self.in_popup || !self.shield.is_some_and(|s| s.has(self.mouse)))
    }
    /// Press-and-release behaviour: (hovered, held, clicked).
    pub fn behave(&mut self, key: u64, r: RectF, on: bool) -> (bool, bool, bool) {
        let hot = on && self.hot(r);
        if hot && self.pressed && self.active == 0 {
            self.active = key;
        }
        let held = self.active == key;
        (hot && (held || self.active == 0), held && self.down, held && self.released && hot)
    }
    /// Mark an area that the window draws itself as interface.
    pub fn cover(&mut self, r: RectF) {
        self.panels.push(r);
    }
    pub fn panel(&mut self, c: &Canvas, r: RectF, t: &Theme) {
        self.panels.push(r);
        c.rrect(r, 8.0, alpha(t.surface, 0.97));
        c.frame(r.inset(0.5), 7.5, 1.0, t.border);
    }
    fn tooltip(&mut self, key: u64, r: RectF, text: &str) {
        if !text.is_empty() && self.active == 0 && r.has(self.mouse) {
            self.tip = Some((key, text.into(), r));
        }
    }
    fn draw_tip(&mut self, c: &Canvas) {
        let Some((key, text, r)) = self.tip.take() else {
            self.tip_since = None;
            return;
        };
        let since = match self.tip_since {
            Some((k, s)) if k == key => s,
            _ => {
                self.tip_since = Some((key, Instant::now()));
                Instant::now()
            }
        };
        let ms = since.elapsed().as_millis() as f32;
        if ms < 520.0 {
            self.animating = true;
        }
        let a = ease((ms - 400.0) / 120.0);
        if a <= 0.0 {
            return;
        }
        let f = ui_font(12.0);
        let (w, _) = c.gpu.measure(&text, &f);
        let (bw, bh) = (w + 16.0, 26.0);
        let mut limit = windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U::default();
        unsafe {
            if let Ok(t) = c.dc.GetTarget() {
                use windows::core::Interface;
                if let Ok(b) = t.cast::<windows::Win32::Graphics::Direct2D::ID2D1Bitmap1>() {
                    limit = b.GetPixelSize();
                }
            }
        }
        let max = (limit.width as f32 / self.scale - bw - 4.0).max(4.0);
        let y = if r.y > bh + 10.0 { r.y - bh - 8.0 } else { r.b() + 8.0 };
        let b = RectF::new((r.cx() - bw / 2.0).clamp(4.0, max), y, bw, bh);
        c.layer(a, None, || {
            c.rrect(b, 6.0, rgb(0x27272a));
            c.frame(b.inset(0.5), 5.5, 1.0, rgb(0x3f3f46));
            c.text(&text, b, &f, rgb(0xf4f4f5), Align::Center);
        });
    }

    /// Square icon button, 36 px in the original strip.
    #[allow(clippy::too_many_arguments)]
    pub fn icon(&mut self, c: &Canvas, r: RectF, t: &Theme, name: &'static str, rot: f32, on: bool, enabled: bool, tip: &str) -> bool {
        let key = id((name, r.x as i32, r.y as i32, tip));
        let (hot, held, click) = self.behave(key, r, enabled);
        let h = self.anim(key, (hot || held) as u32 as f32, 90.0);
        let s = self.anim(key ^ 1, on as u32 as f32, 120.0);
        let b = r.inset(2.0);
        c.rrect(b, 6.0, alpha(t.hover, h));
        c.rrect(b, 6.0, alpha(t.selected, s));
        let press = self.anim(key ^ 2, held as u32 as f32, 70.0);
        c.icon(name, r, 22.0 - press * 2.0, rot, alpha(t.ink, if enabled { 1.0 } else { 0.35 }));
        self.tooltip(key, r, tip);
        click
    }
    /// A tool in the bar of an editor window: a smaller icon with more air than `icon`.
    pub fn tool(&mut self, c: &Canvas, r: RectF, t: &Theme, name: &'static str, rot: f32, on: bool, enabled: bool, tip: &str) -> bool {
        let key = id((name, r.x as i32, r.y as i32, tip));
        let (hot, held, click) = self.behave(key, r, enabled);
        let h = self.anim(key, (hot || held) as u32 as f32, 90.0);
        let s = self.anim(key ^ 1, on as u32 as f32, 120.0);
        let b = RectF::new(r.cx() - 17.0, r.cy() - 15.0, 34.0, 30.0);
        c.rrect(b, 7.0, alpha(t.hover, h));
        c.rrect(b, 7.0, alpha(t.selected, s));
        let press = self.anim(key ^ 2, held as u32 as f32, 70.0);
        c.icon(name, r, 19.0 - press * 1.5, rot, alpha(t.ink, if enabled { 1.0 } else { 0.3 }));
        self.tooltip(key, r, tip);
        click
    }
    /// A round colour to pick. The current one has a ring.
    pub fn dot(&mut self, c: &Canvas, r: RectF, t: &Theme, col: Color, on: bool, tip: &str) -> bool {
        let key = id((r.x as i32, r.y as i32, "dot"));
        let (hot, held, click) = self.behave(key, r, true);
        let h = self.anim(key, (hot || held) as u32 as f32, 90.0);
        let s = self.anim(key ^ 1, on as u32 as f32, 120.0);
        c.circle(r.center(), 7.5 + h, col);
        c.ring(r.center(), 7.0 + h, 1.0, alpha(t.ink, 0.16));
        c.ring(r.center(), 10.5, 1.5, alpha(t.ink, s));
        self.tooltip(key, r, tip);
        click
    }
    /// All colours in a ring with the current colour in the middle. It opens the colour picker.
    pub fn color_ring(&mut self, c: &Canvas, r: RectF, t: &Theme, col: Color, open: bool, tip: &str) -> bool {
        let key = id((r.x as i32, r.y as i32, "ring"));
        let (hot, held, click) = self.behave(key, r, true);
        let h = self.anim(key, (hot || held) as u32 as f32, 90.0);
        let s = self.anim(key ^ 1, open as u32 as f32, 120.0);
        let (m, size) = (r.center(), 8.5 + h);
        const PARTS: usize = 90;
        for i in 0..PARTS {
            let (sin, cos) = (i as f32 / PARTS as f32 * std::f32::consts::TAU).sin_cos();
            let at = |d: f32| (m.0 + sin * d, m.1 - cos * d);
            c.line(at(size - 3.5), at(size - 0.6), 1.4, hsv_rgb([i as f32 / PARTS as f32, 0.72, 1.0]));
        }
        // Smooth circles cover the ends of the lines.
        c.ring(m, size - 0.5, 1.0, alpha(t.ink, 0.16));
        c.circle(m, size - 2.8, t.surface);
        c.circle(m, size - 4.3, alpha(col, 1.0));
        c.ring(m, size - 4.8, 1.0, alpha(t.ink, 0.16));
        c.ring(m, 11.5, 1.5, alpha(t.ink, s));
        self.tooltip(key, r, tip);
        click
    }
    pub fn button(&mut self, c: &Canvas, r: RectF, t: &Theme, text: &str, on: bool, enabled: bool) -> bool {
        let key = id((text, r.x as i32, r.y as i32));
        let (hot, held, click) = self.behave(key, r, enabled);
        let h = self.anim(key, (hot || held) as u32 as f32, 90.0);
        let s = self.anim(key ^ 1, on as u32 as f32, 120.0);
        c.rrect(r, 6.0, alpha(t.hover, h));
        c.rrect(r, 6.0, alpha(t.selected, s));
        c.text(text, r.inset(4.0), &ui_font(13.0), alpha(t.ink, if enabled { 1.0 } else { 0.35 }), Align::Center);
        click
    }
    /// Menu row with an optional icon and key hint.
    pub fn row(&mut self, c: &Canvas, r: RectF, t: &Theme, icon: Option<&'static str>, text: &str, hint: &str, on: bool, enabled: bool) -> bool {
        let key = id((text, r.x as i32, r.y as i32, "row"));
        let (hot, held, click) = self.behave(key, r, enabled);
        let h = self.anim(key, (hot || held) as u32 as f32, 80.0);
        c.rrect(r, 5.0, alpha(t.hover, h));
        if on {
            c.rrect(r, 5.0, t.selected);
        }
        let a = if enabled { 1.0 } else { 0.35 };
        let mut x = r.x + 10.0;
        if let Some(i) = icon {
            c.icon(i, RectF::new(r.x + 6.0, r.y, 20.0, r.h), 17.0, 0.0, alpha(t.ink, a));
            x += 24.0;
        }
        c.text(text, RectF::new(x, r.y, r.r() - x - 8.0, r.h), &ui_font(13.0), alpha(t.ink, a), Align::Left);
        if !hint.is_empty() {
            c.text(hint, RectF::new(r.x, r.y, r.w - 10.0, r.h), &ui_font(12.0), alpha(t.muted, a), Align::Right);
        }
        click
    }
    pub fn label(&self, c: &Canvas, r: RectF, t: &Theme, text: &str) {
        c.text(text, r, &ui_font(13.0), t.muted, Align::Left);
    }
    pub fn toggle(&mut self, c: &Canvas, r: RectF, t: &Theme, text: &str, on: &mut bool) -> bool {
        let key = id((text, r.x as i32, r.y as i32, "tog"));
        let (_, _, click) = self.behave(key, r, true);
        if click {
            *on = !*on;
        }
        self.label(c, r, t, text);
        let s = self.anim(key, *on as u32 as f32, 130.0);
        let k = RectF::new(r.r() - 32.0, r.cy() - 9.0, 32.0, 18.0);
        c.rrect(k, 9.0, mix(t.accent, mix(t.ink, t.surface, 0.22), s));
        c.circle((k.x + 9.0 + 14.0 * s, k.cy()), 6.5, rgb(0xffffff));
        click
    }
    /// Horizontal slider with label and value. Returns true while it changes.
    #[allow(clippy::too_many_arguments)]
    pub fn slider(&mut self, c: &Canvas, r: RectF, t: &Theme, text: &str, v: &mut f32, lo: f32, hi: f32, step: f32) -> bool {
        let key = id((text, r.x as i32, r.y as i32, "sl"));
        let label_w = (r.w * 0.36).min(130.0);
        self.label(c, RectF::new(r.x, r.y, label_w, r.h), t, text);
        let tr = RectF::new(r.x + label_w + 6.0, r.y, r.w - label_w - 52.0, r.h);
        let (hot, held, _) = self.behave(key, tr, true);
        let before = *v;
        let snap = |x: f32| ((x / step).round() * step).clamp(lo, hi);
        if held {
            *v = snap(lo + ((self.mouse.0 - tr.x) / tr.w).clamp(0.0, 1.0) * (hi - lo));
        } else if hot && self.wheel != 0.0 {
            *v = snap(*v + self.wheel.signum() * step);
        }
        let k = ((*v - lo) / (hi - lo)).clamp(0.0, 1.0);
        c.rrect(RectF::new(tr.x, tr.cy() - 1.5, tr.w, 3.0), 1.5, mix(t.ink, t.surface, 0.2));
        c.rrect(RectF::new(tr.x, tr.cy() - 1.5, tr.w * k, 3.0), 1.5, t.accent);
        let g = self.anim(key, (hot || held) as u32 as f32, 90.0);
        c.circle((tr.x + tr.w * k, tr.cy()), 5.5 + 1.5 * g, t.ink);
        let mut value = *v;
        let nr = RectF::new(r.r() - 42.0, r.cy() - 12.0, 42.0, 24.0);
        if self.number(c, nr, t, key ^ 77, &mut value, step) {
            *v = snap(value);
        }
        *v != before
    }
    fn number(&mut self, c: &Canvas, r: RectF, t: &Theme, key: u64, v: &mut f32, step: f32) -> bool {
        let mut s = if step >= 1.0 { format!("{v:.0}") } else if step >= 0.1 { format!("{v:.1}") } else { format!("{v:.2}") };
        if self.field(c, r, t, key, &mut s, "") {
            if let Ok(n) = s.trim().replace(',', ".").parse() {
                *v = n;
                return true;
            }
        }
        false
    }
    /// Text field. Returns true when the user confirms with Enter or leaves the field after a change.
    pub fn field(&mut self, c: &Canvas, r: RectF, t: &Theme, key: u64, text: &mut String, hint: &str) -> bool {
        let (hot, held, _) = self.behave(key, r, true);
        let f = ui_font(13.0);
        let inner = RectF::new(r.x + 6.0, r.y, r.w - 12.0, r.h);
        let mut done = false;
        let press_here = hot && self.pressed;
        if self.focus == key {
            let leave = self.pressed && !hot;
            if self.cancel_edit {
                self.focus = 0;
            } else if self.submit || leave {
                done = *text != self.edit.text;
                *text = self.edit.text.clone();
                self.focus = 0;
            }
        }
        if press_here && self.focus != key {
            self.focus = key;
            self.edit = TextEdit::new(text);
            self.edit.select_all();
            self.active = 0;
        }
        let on = self.focus == key;
        c.rrect(r, 5.0, mix(t.ink, t.surface, if hot || on { 0.1 } else { 0.06 }));
        if on {
            c.frame(r.inset(0.5), 4.5, 1.0, t.accent);
            let l = self.edit.layout(c, &f, 10000.0, Align::Left, false);
            let top = r.cy() - metrics(&l).height / 2.0;
            if held && !press_here {
                let i = self.edit.hit(&l, self.mouse.0 - inner.x, self.mouse.1 - top);
                self.edit.caret = i;
            }
            let caret = self.edit.caret_rect(&l);
            let dx = (inner.w - 2.0 - caret.x).min(0.0);
            c.clip(inner, || self.edit.draw(c, &l, (inner.x + dx, top), t.ink, t.accent));
            self.animating = true;
        } else if text.is_empty() {
            c.text(hint, inner, &f, t.muted, Align::Left);
        } else {
            c.text(text, inner, &f, t.ink, if r.w < 60.0 { Align::Center } else { Align::Left });
        }
        done
    }
    pub fn field_text(&self, key: u64) -> Option<&str> {
        (self.focus == key).then_some(self.edit.text.as_str())
    }
    pub fn focus_field(&mut self, key: u64, text: &str) {
        self.focus = key;
        self.edit = TextEdit::new(text);
    }
    pub fn swatch(&mut self, c: &Canvas, r: RectF, t: &Theme, col: Color, on: bool) -> bool {
        let key = id((r.x as i32, r.y as i32, "sw"));
        let (hot, _, click) = self.behave(key, r, true);
        let g = self.anim(key, (hot || on) as u32 as f32, 90.0);
        let b = r.inset(3.0 - g);
        checker(c, b, 4.0);
        c.rrect(b, 4.0, col);
        c.frame(b.inset(0.5), 3.5, 1.0, t.border);
        if on {
            c.frame(r.inset(0.75), 6.0, 1.5, t.accent);
        }
        click
    }

    /// Compact drop-down like the original InlineSelect. Returns the new index.
    #[allow(clippy::too_many_arguments)]
    pub fn select(&mut self, c: &Canvas, r: RectF, t: &Theme, key: &str, prefix: &str, items: &[String], cur: usize, bounds: RectF) -> Option<usize> {
        let k = id((key, "select"));
        if let Some((pk, idx)) = self.picked_select
            && pk == k
        {
            self.picked_select = None;
            return Some(idx);
        }
        let (hot, held, click) = self.behave(k, r, true);
        let open = self.popup == k;
        let h = self.anim(k, (hot || held || open) as u32 as f32, 90.0);
        c.rrect(r, 6.0, alpha(t.hover, h));
        let label = items.get(cur).cloned().unwrap_or_default();
        let mut x = r.x + 8.0;
        if !prefix.is_empty() {
            let w = c.gpu.measure(prefix, &ui_font(13.0)).0;
            c.text(prefix, RectF::new(x, r.y, w + 1.0, r.h), &ui_font(13.0), t.muted, Align::Left);
            x += w + 5.0;
        }
        c.text(&label, RectF::new(x, r.y, r.r() - 22.0 - x, r.h), &ui_font(13.0), t.ink, Align::Left);
        let o = self.anim(k ^ 1, open as u32 as f32, 110.0);
        c.icon("keyboard_arrow_down", RectF::new(r.r() - 21.0, r.y, 16.0, r.h), 15.0, 180.0 * o, t.muted);
        if click {
            self.popup = if open { 0 } else { k };
            self.popup_open_frame = true;
            self.scroll.remove(&k);
            self.animating = true;
            return None;
        }
        if o > 0.01 {
            // Defer drawing the dropdown menu until the end of `Ui::frame` so rows below never paint over it.
            self.pending_select = Some((k, r, items.to_vec(), cur, bounds, *t, o, open));
        }
        None
    }
    fn draw_select_popup(&mut self, c: &Canvas, k: u64, r: RectF, items: &[String], cur: usize, bounds: RectF, t: &Theme, o: f32, open: bool) {
        let f = ui_font(13.0);
        let w = items.iter().map(|i| c.gpu.measure(i, &f).0).fold(r.w - 28.0, f32::max) + 40.0;
        let full = items.len() as f32 * 30.0 + 10.0;
        let up = r.y - bounds.y > bounds.b() - r.b();
        let ph = full.min(if up { r.y - bounds.y } else { bounds.b() - r.b() } - 12.0).min(420.0);
        let slide = (1.0 - o) * 4.0;
        let y = if up { r.y - ph - 6.0 + slide } else { r.b() + 6.0 - slide };
        let p = RectF::new(r.x.min(bounds.r() - w - 4.0).max(bounds.x + 4.0), y, w, ph);
        let mut pick = None;
        self.overlay_popup(c, p, o, open, t, |ui, c| {
            let mut s = *ui.scroll.get(&k).unwrap_or(&0.0);
            if p.has(ui.mouse) {
                s = (s - ui.wheel * 60.0).clamp(0.0, (full - ph).max(0.0));
            }
            ui.scroll.insert(k, s);
            c.clip(p.inset(4.0), || {
                for (i, it) in items.iter().enumerate() {
                    let rr = RectF::new(p.x + 5.0, p.y + 5.0 + i as f32 * 30.0 - s, w - 10.0, 29.0);
                    if rr.b() < p.y || rr.y > p.b() {
                        continue;
                    }
                    if ui.row(c, rr, t, (i == cur).then_some("check"), it, "", false, open) {
                        pick = Some(i);
                    }
                }
            });
        });
        if let Some(idx) = pick {
            self.popup = 0;
            self.picked_select = Some((k, idx));
            self.animating = true;
        }
    }
    /// Draw a floating panel now and keep it above by registering its area.
    pub fn overlay_popup(&mut self, c: &Canvas, p: RectF, a: f32, open: bool, t: &Theme, f: impl FnOnce(&mut Ui, &Canvas)) {
        if open {
            self.panels.push(p);
            self.next_shield = Some(p);
            if p.has(self.mouse) {
                self.popup_open_frame = true;
            }
        }
        c.layer(a, None, || {
            c.rrect(p, 8.0, t.surface);
            c.frame(p.inset(0.5), 7.5, 1.0, t.border);
            let was = std::mem::replace(&mut self.in_popup, true);
            f(self, c);
            self.in_popup = was;
        });
    }
    pub fn held(&self) -> bool {
        self.down
    }
    pub fn scroll_of(&mut self, key: u64, area: RectF, full: f32) -> f32 {
        let w = if area.has(self.mouse) { self.wheel } else { 0.0 };
        let s = self.scroll.entry(key).or_insert(0.0);
        *s = (*s - w * 60.0).clamp(0.0, (full - area.h).max(0.0));
        *s
    }

    /// Saturation/value square, hue strip, optional alpha strip.
    pub fn color_field(&mut self, c: &Canvas, r: RectF, hsv: &mut [f32; 3], a: &mut f32, with_alpha: bool) -> bool {
        let strips = if with_alpha { 2.0 } else { 1.0 };
        let sv = RectF::new(r.x, r.y, r.w - strips * 26.0, r.h);
        let hue = RectF::new(sv.r() + 8.0, r.y, 18.0, r.h);
        let al = RectF::new(hue.r() + 8.0, r.y, 18.0, r.h);
        let before = (*hsv, *a);
        let py = |r: RectF, m: P| ((m.1 - r.y) / r.h).clamp(0.0, 1.0);
        if self.behave(id("sv"), sv, true).1 {
            hsv[1] = ((self.mouse.0 - sv.x) / sv.w).clamp(0.0, 1.0);
            hsv[2] = 1.0 - py(sv, self.mouse);
        }
        if self.behave(id("hue"), hue, true).1 {
            hsv[0] = py(hue, self.mouse).min(0.9999);
        }
        if with_alpha && self.behave(id("alpha"), al, true).1 {
            *a = 1.0 - py(al, self.mouse);
        }
        c.rrect(sv, 4.0, hsv_rgb([hsv[0], 1.0, 1.0]));
        c.gradient_rrect(sv, 4.0, (sv.x, 0.0), (sv.r(), 0.0), &[(0.0, rgb(0xffffff)), (1.0, alpha(rgb(0xffffff), 0.0))]);
        c.gradient_rrect(sv, 4.0, (0.0, sv.y), (0.0, sv.b()), &[(0.0, [0.0; 4]), (1.0, rgb(0))]);
        let stops: Vec<_> = (0..=6).map(|i| (i as f32 / 6.0, hsv_rgb([i as f32 / 6.0, 1.0, 1.0]))).collect();
        c.gradient_rrect(hue, 4.0, (0.0, hue.y), (0.0, hue.b()), &stops);
        let mark = |r: RectF, v: f32| {
            let y = (r.y + v * r.h).clamp(r.y + 3.0, r.b() - 3.0);
            let m = RectF::new(r.x - 1.0, y - 3.0, r.w + 2.0, 6.0);
            c.frame(m, 3.0, 3.0, alpha(rgb(0), 0.5));
            c.frame(m, 3.0, 1.5, rgb(0xffffff));
        };
        mark(hue, hsv[0]);
        if with_alpha {
            checker(c, al, 4.0);
            let k = hsv_rgb(*hsv);
            c.gradient_rrect(al, 4.0, (0.0, al.y), (0.0, al.b()), &[(0.0, k), (1.0, alpha(k, 0.0))]);
            mark(al, 1.0 - *a);
        }
        let p = (sv.x + hsv[1] * sv.w, sv.y + (1.0 - hsv[2]) * sv.h);
        c.ring(p, 6.0, 3.0, alpha(rgb(0), 0.5));
        c.ring(p, 6.0, 1.5, rgb(0xffffff));
        before != (*hsv, *a)
    }
    pub fn cursor(&self) -> PCWSTR {
        if self.hand { IDC_HAND } else { IDC_ARROW }
    }
}

pub fn checker(c: &Canvas, r: RectF, s: f32) {
    c.fill(r, rgb(0xffffff));
    c.clip(r, || {
        for j in 0..(r.h / s).ceil() as i32 {
            for i in 0..(r.w / s).ceil() as i32 {
                if (i + j) % 2 == 1 {
                    c.fill(RectF::new(r.x + i as f32 * s, r.y + j as f32 * s, s, s), rgb(0xd4d4d8));
                }
            }
        }
    });
}
pub fn hsv_rgb(h: [f32; 3]) -> Color {
    let f = |n: f32| {
        let k = (n + h[0] * 6.0) % 6.0;
        h[2] - h[2] * h[1] * k.min(4.0 - k).clamp(0.0, 1.0)
    };
    [f(5.0), f(3.0), f(1.0), 1.0]
}
pub fn rgb_hsv(c: Color) -> [f32; 3] {
    let (r, g, b) = (c[0], c[1], c[2]);
    let max = r.max(g).max(b);
    let d = max - r.min(g).min(b);
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    [h / 6.0, if max == 0.0 { 0.0 } else { d / max }, max]
}

/// Text with a caret and a selection. Positions are UTF-16 units, as DirectWrite uses.
#[derive(Clone, Default)]
pub struct TextEdit {
    pub text: String,
    pub caret: usize,
    pub anchor: usize,
}
impl TextEdit {
    pub fn new(s: &str) -> Self {
        let n = s.encode_utf16().count();
        Self { text: s.into(), caret: n, anchor: n }
    }
    fn units(&self) -> Vec<u16> {
        self.text.encode_utf16().collect()
    }
    pub fn select_word(&mut self) {
        let u = self.units();
        let is = |c: u16| char::from_u32(c as u32).is_none_or(|c| c.is_alphanumeric() || c == '_');
        while self.anchor > 0 && is(u[self.anchor - 1]) {
            self.anchor -= 1;
        }
        while self.caret < u.len() && is(u[self.caret]) {
            self.caret += 1;
        }
    }
    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.units().len();
    }
    pub fn range(&self) -> Range<usize> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }
    pub fn insert(&mut self, s: &str) {
        let mut u = self.units();
        let r = self.range();
        let start = r.start;
        u.splice(r, s.encode_utf16());
        self.text = String::from_utf16_lossy(&u);
        self.caret = start + s.encode_utf16().count();
        self.anchor = self.caret;
    }
    pub fn selected(&self) -> String {
        String::from_utf16_lossy(&self.units()[self.range()])
    }
    /// Handle an editing key. Up and Down need `vertical`.
    pub fn key(&mut self, k: VIRTUAL_KEY, multiline: bool) -> bool {
        let u = self.units();
        let word = |i: usize, dir: i32| {
            let is = |i: usize| char::from_u32(u[i] as u32).is_none_or(|c| c.is_alphanumeric() || c == '_');
            let mut i = i;
            if dir < 0 {
                while i > 0 && !is(i - 1) {
                    i -= 1;
                }
                while i > 0 && is(i - 1) {
                    i -= 1;
                }
            } else {
                while i < u.len() && is(i) {
                    i += 1;
                }
                while i < u.len() && !is(i) {
                    i += 1;
                }
            }
            i
        };
        let step = |i: usize, dir: i32| {
            if ctrl() {
                return word(i, dir);
            }
            if dir < 0 {
                let n = i.saturating_sub(1);
                if n > 0 && (0xDC00..0xE000).contains(&u[n]) { n - 1 } else { n }
            } else {
                let n = (i + 1).min(u.len());
                if n < u.len() && (0xDC00..0xE000).contains(&u[n]) { n + 1 } else { n }
            }
        };
        let line_start = |i: usize| u[..i].iter().rposition(|c| *c == 10).map_or(0, |p| p + 1);
        let line_end = |i: usize| u[i..].iter().position(|c| *c == 10).map_or(u.len(), |p| i + p);
        let mut to = None;
        match k {
            VK_LEFT => to = Some(if !shift() && self.caret != self.anchor { self.range().start } else { step(self.caret, -1) }),
            VK_RIGHT => to = Some(if !shift() && self.caret != self.anchor { self.range().end } else { step(self.caret, 1) }),
            VK_HOME => to = Some(if ctrl() { 0 } else { line_start(self.caret) }),
            VK_END => to = Some(if ctrl() { u.len() } else { line_end(self.caret) }),
            VK_BACK | VK_DELETE => {
                if self.caret == self.anchor {
                    self.anchor = step(self.caret, if k == VK_BACK { -1 } else { 1 });
                }
                self.insert("");
            }
            VK_RETURN if multiline => self.insert("\n"),
            VK_A if ctrl() => self.select_all(),
            VK_C | VK_X if ctrl() => {
                if self.caret != self.anchor {
                    let _ = crate::clip::set_text(&self.selected());
                    if k == VK_X {
                        self.insert("");
                    }
                }
            }
            VK_V if ctrl() => {
                if let Some(mut s) = crate::clip::text() {
                    s = s.replace("\r\n", "\n");
                    if !multiline {
                        s = s.replace('\n', " ");
                    }
                    self.insert(&s);
                }
            }
            _ => return false,
        }
        if let Some(i) = to {
            self.caret = i;
            if !shift() {
                self.anchor = i;
            }
        }
        true
    }
    pub fn vertical(&mut self, l: &IDWriteTextLayout, dir: f32) {
        let r = self.caret_rect(l);
        self.caret = self.hit(l, r.x, r.cy() + dir * r.h);
        if !shift() {
            self.anchor = self.caret;
        }
    }
    pub fn layout(&self, c: &Canvas, f: &Font, w: f32, align: Align, wrap: bool) -> IDWriteTextLayout {
        c.gpu.layout(&self.text, f, w, 1e6, align, wrap)
    }
    pub fn hit(&self, l: &IDWriteTextLayout, x: f32, y: f32) -> usize {
        let (mut tail, mut inside, mut m) = (BOOL(0), BOOL(0), DWRITE_HIT_TEST_METRICS::default());
        unsafe {
            let _ = l.HitTestPoint(x, y, &mut tail, &mut inside, &mut m);
        }
        (m.textPosition + if tail.as_bool() { m.length } else { 0 }) as usize
    }
    pub fn caret_rect(&self, l: &IDWriteTextLayout) -> RectF {
        let (mut x, mut y, mut m) = (0.0, 0.0, DWRITE_HIT_TEST_METRICS::default());
        unsafe {
            let _ = l.HitTestTextPosition(self.caret as u32, false, &mut x, &mut y, &mut m);
        }
        RectF::new(x, y, 1.5, m.height)
    }
    pub fn draw(&self, c: &Canvas, l: &IDWriteTextLayout, at: P, ink: Color, accent: Color) {
        let r = self.range();
        if !r.is_empty() {
            for b in range_rects(l, r) {
                c.fill(b.offset(at.0, at.1), alpha(accent, 0.4));
            }
        }
        c.text_layout(l, at, ink);
        thread_local!(static T0: Instant = Instant::now());
        if T0.with(|t| t.elapsed().as_millis() % 1060 < 560) {
            c.fill(self.caret_rect(l).offset(at.0, at.1), ink);
        }
    }
}
pub fn range_rects(l: &IDWriteTextLayout, r: Range<usize>) -> Vec<RectF> {
    unsafe {
        let mut n = 0;
        let _ = l.HitTestTextRange(r.start as u32, r.len() as u32, 0.0, 0.0, None, &mut n);
        let mut m = vec![DWRITE_HIT_TEST_METRICS::default(); n as usize];
        let _ = l.HitTestTextRange(r.start as u32, r.len() as u32, 0.0, 0.0, Some(&mut m), &mut n);
        m.iter().map(|m| RectF::new(m.left, m.top, m.width, m.height)).collect()
    }
}
