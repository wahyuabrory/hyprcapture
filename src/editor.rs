//! The annotation editor: canvas interaction plus the floating toolbar. Hosted by the overlay and by editor windows.
use crate::ann::*;
use crate::config::dir;
use crate::doc::*;
use crate::fxpanel::FxPanel;
use crate::gfx::*;
use crate::i18n::tr;
use crate::img::{Image, Rect};
use crate::ocr::LiveText;
use crate::ui::*;
use crate::win::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::PCWSTR;
use windows_numerics::Matrix3x2;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Act {
    Confirm,
    Cancel,
    Save,
    SaveAs,
    ExportPdf,
    Copy,
    Pin,
    Print,
    Reselect,
    Open,
    New,
    /// Capture another area onto this canvas.
    Add,
    /// Start a scrolling capture of the same area.
    Scroll,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Drag {
    None,
    New,
    Move,
    Handle(usize),
    Rotate,
    Tail,
    Curve,
    Pan,
    Area(P, P),
    Caret,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Pop {
    None,
    Group(usize),
    Color(u8),
    Style,
    Emoji,
    Cursor,
    Image,
    More,
    Backdrop,
}
struct Typing {
    id: u64,
    edit: TextEdit,
    fresh: bool,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Prefs {
    styles: HashMap<Tool, Style>,
    groups: HashMap<usize, usize>,
    dark: Option<bool>,
    recent: Vec<Color>,
    backdrop: Backdrop,
}
impl Prefs {
    fn load() -> Self {
        std::fs::read_to_string(dir().join("editor.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }
    fn save(&self) {
        let r = serde_json::to_string(self).map_err(anyhow::Error::from).and_then(|s| Ok(std::fs::write(dir().join("editor.json"), s)?));
        if let Err(e) = r {
            crate::log(&format!("cannot save editor.json: {e}"));
        }
    }
}

/// (tool, icon, label, shortcut, preset)
type Choice = (Tool, &'static str, &'static str, &'static str, u8);
/// The zoom levels of the wheel and the keys.
const ZOOMS: [f32; 14] = [0.1, 0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0];
/// Height of the bar at the top of an editor window.
pub const TOP: f32 = 44.0;
/// The order of the groups in that bar. The other tools are in its menu.
const BAR: [usize; 9] = [0, 2, 4, 5, 1, 6, 3, 9, 8];
const INKS: [u32; 7] = [0xff5252, 0xff9f1c, 0xffd43b, 0x30d158, 0x2f6bff, 0xffffff, 0x1c1c1e];
/// One strip button per group. The button shows the last used choice.
const GROUPS: &[&[Choice]] = &[
    &[(Tool::Select, "arrow_selector_tool", "Select", "V", 0)],
    &[
        (Tool::Rect, "crop_square", "Rectangle", "R", 0),
        (Tool::Rect, "rounded_corner", "Rounded rectangle", "", 1),
        (Tool::Rect, "rectangle_fill1", "Filled rectangle", "Shift+R", 2),
        (Tool::Ellipse, "circle", "Ellipse", "E", 0),
        (Tool::Ellipse, "circle_fill1", "Filled ellipse", "", 2),
    ],
    &[
        (Tool::Arrow, "north_east", "Arrow", "A", 0),
        (Tool::Arrow, "trending_up", "Curved arrow", "", 1),
        (Tool::Arrow, "open_in_full", "Double headed", "", 2),
        (Tool::Arrow, "swap_calls", "Double curved", "", 3),
        (Tool::Line, "horizontal_rule", "Line", "L", 0),
    ],
    &[
        (Tool::Pen, "edit", "Pen", "F", 0),
        (Tool::Highlighter, "ink_highlighter", "Highlighter", "Shift+H", 0),
        (Tool::Marker, "highlight", "Highlight area", "H", 0),
        (Tool::Eraser, "ink_eraser", "Smart eraser", "W", 0),
    ],
    &[(Tool::Text, "text_fields", "Text", "T", 0), (Tool::Balloon, "chat_bubble", "Speech balloon", "O", 0)],
    &[(Tool::Step, "counter_1", "Number", "N", 0)],
    &[
        (Tool::Mosaic, "blur_on", "Mosaic", "P", 0),
        (Tool::Blur, "lens_blur", "Blur", "B", 0),
        (Tool::Remove, "remove", "Remove an object", "G", 0),
        (Tool::Remove, "hide_text", "Hide text", "Shift+G", 1),
        (Tool::Magnify, "zoom_in", "Magnify", "M", 0),
        (Tool::Spotlight, "center_focus_strong", "Spotlight", "S", 0),
    ],
    &[
        (Tool::Image, "image", "Insert image", "I", 0),
        (Tool::Emoji, "mood", "Emoji", "J", 0),
        (Tool::Cursor, "ads_click", "Cursor", "K", 0),
        (Tool::Clone, "clone", "Clone area", "D", 0),
    ],
    &[(Tool::Crop, "crop", "Crop", "C", 0), (Tool::CutOut, "content_cut", "Cut out", "U", 0)],
    &[(Tool::Ruler, "ruler_v", "Vertical ruler", "\u{2191}", 0), (Tool::Ruler, "ruler_h", "Horizontal ruler", "\u{2192}", 1)],
];
const PALETTE: [u32; 12] = [0xff5252, 0xff9f1c, 0xffd43b, 0x30d158, 0x22c1c3, 0x2f6bff, 0xec4899, 0x8b5e3c, 0xffffff, 0xa1a1aa, 0x52525b, 0x1c1c1e];
const EMOJI: &str = "👍 👎 👌 👏 🙏 💪 👀 👉 👈 👆 👇 ✌️ 😀 😂 😅 😊 😍 😎 🤔 😮 😢 😡 🥳 😴 ✅ ❌ ❓ ❗ ⚠️ 🚫 ⭐ 🔥 💡 🎯 🚀 🎉 ❤️ 💔 💯 📌 📍 🔒 🔓 🔍 🐛 🛠️ ⚙️ 📎 1️⃣ 2️⃣ 3️⃣ 4️⃣ 5️⃣ ➡️ ⬅️ ⬆️ ⬇️ 🔄 ⏰ 📷";
const CURSORS: [PCWSTR; 14] = [
    IDC_ARROW, IDC_HAND, IDC_IBEAM, IDC_CROSS, IDC_WAIT, IDC_APPSTARTING, IDC_HELP, IDC_NO, IDC_SIZEALL, IDC_SIZENS, IDC_SIZEWE, IDC_SIZENESW, IDC_SIZENWSE, IDC_UPARROW,
];

pub struct Editor {
    pub doc: Doc,
    undo: Vec<Doc>,
    redo: Vec<Doc>,
    before: Option<Doc>,
    pub cache: Cache,
    tool: Tool,
    preset: u8,
    prefs: Prefs,
    pub theme: Theme,
    pub zoom: f32,
    pub pan: P,
    /// While the view moves: what the screen shows, and when it was drawn. It follows `zoom` and `pan`.
    goal: Option<(f32, P, std::time::Instant)>,
    /// Window area for the canvas, physical pixels.
    pub area: RectF,
    sel: Option<u64>,
    next_id: u64,
    drag: Drag,
    last: P,
    grab: P,
    orig: Option<Ann>,
    mouse: P,
    space: bool,
    typing: Option<Typing>,
    pop: Pop,
    pop_anchor: RectF,
    hsv: [f32; 3],
    fonts: Vec<String>,
    font_list: bool,
    font_filter: String,
    pub live: Option<LiveText>,
    pub ocr: crate::config::OcrMode,
    pub fx: Option<FxPanel>,
    pub acts: Vec<Act>,
    clipboard: Option<Ann>,
    /// Space for the capture controls under the strip, in DIP.
    pub accessory: (f32, f32),
    pub accessory_at: RectF,
    bar: Option<RectF>,
    /// Buttons in the bar of an editor window, in DIP. The rest of the bar moves the window.
    pub controls: Vec<RectF>,
    /// The last colour under the pointer.
    spot: Color,
    pub in_place: bool,
    /// Where an in-place picture sits at 100%.
    home: P,
    pub can_scroll: bool,
    pub hdr: Option<f32>,
    pub show_save: bool,
    popup_key: u64,
    resize_text: [String; 2],
    canvas_resize: bool,
    pub status: Option<(String, std::time::Instant)>,
}

impl Editor {
    pub fn new(img: Image, cfg: &crate::config::Config) -> Self {
        let prefs = Prefs::load();
        let dark = app_dark();
        Self {
            doc: Doc::new(img),
            undo: vec![],
            redo: vec![],
            before: None,
            cache: Cache::default(),
            tool: Tool::Select,
            preset: 0,
            prefs,
            theme: Theme::new(dark, system_accent()),
            zoom: 1.0,
            pan: (0.0, 0.0),
            goal: None,
            area: RectF::default(),
            sel: None,
            next_id: 1,
            drag: Drag::None,
            last: (0.0, 0.0),
            grab: (0.0, 0.0),
            orig: None,
            mouse: (0.0, 0.0),
            space: false,
            typing: None,
            pop: Pop::None,
            pop_anchor: RectF::default(),
            hsv: [0.0; 3],
            fonts: vec![],
            font_list: false,
            font_filter: String::new(),
            live: None,
            ocr: cfg.ocr_mode,
            fx: None,
            acts: vec![],
            clipboard: None,
            accessory: (0.0, 0.0),
            accessory_at: RectF::default(),
            bar: None,
            controls: vec![],
            spot: rgb(0xffffff),
            in_place: false,
            home: (0.0, 0.0),
            can_scroll: false,
            hdr: None,
            show_save: true,
            popup_key: 0,
            resize_text: Default::default(),
            canvas_resize: false,
            status: None,
        }
    }
    pub fn say(&mut self, s: impl Into<String>) {
        self.status = Some((s.into(), std::time::Instant::now()));
    }

    // ---- view ----
    fn view(&self) -> (f32, P) {
        match self.goal {
            Some((z, p, _)) => (z, p),
            // Whole pixels at 100%, so the picture is sharp. `pan` keeps the parts, so a slow movement is not lost.
            None if self.zoom == 1.0 => (1.0, (self.pan.0.round(), self.pan.1.round())),
            None => (self.zoom, self.pan),
        }
    }
    /// Move the view to a new zoom and pan. A new call only changes the target, so a row of wheel steps is one motion.
    pub fn glide(&mut self, zoom: f32, pan: P) {
        let (z, p) = self.view();
        let since = self.goal.map_or_else(std::time::Instant::now, |g| g.2);
        self.goal = Some((z, p, since));
        (self.zoom, self.pan) = (zoom, pan);
    }
    /// Go a part of the way to the target. Returns true while the view moves.
    fn follow(&mut self) -> bool {
        let Some((z, p, since)) = self.goal else { return false };
        let k = 1.0 - (-since.elapsed().as_secs_f32().min(0.05) / 0.045).exp();
        let z = z + (self.zoom - z) * k;
        let p = (p.0 + (self.pan.0 - p.0) * k, p.1 + (self.pan.1 - p.1) * k);
        let near = (z / self.zoom - 1.0).abs() < 0.0004 && (p.0 - self.pan.0).abs() + (p.1 - self.pan.1).abs() < 0.4;
        self.goal = if near { None } else { Some((z, p, std::time::Instant::now())) };
        !near
    }
    fn frame_rect(&self) -> RectF {
        let (w, h, at) = self.doc.backdrop.frame(self.doc.base.w as f32, self.doc.base.h as f32);
        RectF::new(self.doc.origin.0 as f32 - at.x, self.doc.origin.1 as f32 - at.y, w, h)
    }
    /// The picture with its backdrop, in window pixels.
    pub fn display(&self) -> RectF {
        let r = self.frame_rect();
        let (z, p) = self.view();
        RectF::new(p.0 + r.x * z, p.1 + r.y * z, r.w * z, r.h * z)
    }
    fn to_img(&self, p: P) -> P {
        let (z, o) = self.view();
        ((p.0 - o.0) / z - self.doc.origin.0 as f32, (p.1 - o.1) / z - self.doc.origin.1 as f32)
    }
    fn to_win(&self, p: P) -> P {
        let (z, o) = self.view();
        (o.0 + (p.0 + self.doc.origin.0 as f32) * z, o.1 + (p.1 + self.doc.origin.1 as f32) * z)
    }
    /// Put an in-place picture where it is on the screen, at 100%.
    pub fn place(&mut self, at: P) {
        self.home = at;
        (self.zoom, self.pan, self.goal) = (1.0, at, None);
    }
    pub fn home(&self) -> P {
        self.home
    }
    /// The window without its margins and the toolbar.
    fn room(&self) -> RectF {
        if !self.in_place {
            return self.area;
        }
        RectF::new(self.area.x + 24.0, self.area.y + 24.0, self.area.w - 48.0, self.area.h - 48.0 - 84.0)
    }
    /// The user can move the picture freely, but a part of it stays in the window.
    fn settle(&self, z: f32, pan: P) -> P {
        if self.in_place && z == 1.0 {
            return self.home;
        }
        let (r, a) = (self.frame_rect(), self.room());
        let axis = |pan: f32, at: f32, size: f32, lo: f32, len: f32| {
            let (at, size) = (at * z, size * z);
            let keep = size.min(len) * 0.3;
            pan.clamp(lo + keep - size - at, lo + len - keep - at)
        };
        (axis(pan.0, r.x, r.w, a.x, a.w), axis(pan.1, r.y, r.h, a.y, a.h))
    }
    /// The largest zoom that shows the full picture, and the place for it.
    fn fitted(&self, most: f32) -> (f32, P) {
        let (r, a) = (self.frame_rect(), self.room());
        let z = (a.w / r.w).min(a.h / r.h).clamp(0.01, 1.0).min(most);
        (z, ((a.cx() - (r.x + r.w / 2.0) * z).round(), (a.cy() - (r.y + r.h / 2.0) * z).round()))
    }
    pub fn fit(&mut self, animate: bool) {
        let r = self.frame_rect();
        if self.in_place && r.w <= self.area.w && r.h <= self.area.h {
            return self.glide(1.0, self.home);
        }
        let (z, pan) = self.fitted(1.0);
        if animate { self.glide(z, pan) } else { (self.zoom, self.pan, self.goal) = (z, pan, None) }
    }
    /// Zoom and keep the point of the picture that is under `at` there.
    fn zoom_to(&mut self, at: P, z: f32) {
        let (z0, p) = self.view();
        let k = z / z0;
        let (small, middle) = self.fitted(z);
        // A picture that fits again goes back to the middle.
        let pan = if !self.in_place && small == z && z < self.zoom { middle } else { self.settle(z, (at.0 - (at.0 - p.0) * k, at.1 - (at.1 - p.1) * k)) };
        self.glide(z, pan);
    }
    /// Go to the next fixed zoom level.
    fn zoom_step(&mut self, at: P, up: bool) {
        let z = self.zoom;
        let next = if up { ZOOMS.iter().find(|l| **l > z * 1.001) } else { ZOOMS.iter().rev().find(|l| **l < z * 0.999) };
        if let Some(l) = next {
            self.zoom_to(at, *l);
        }
    }

    // ---- history ----
    fn keep(&mut self) {
        self.undo.push(self.doc.clone());
        if self.undo.len() > 200 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }
    fn step_history(&mut self, back: bool) {
        self.finish_text();
        let (from, to) = if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        if let Some(d) = from.pop() {
            let size = (self.doc.base.w, self.doc.base.h);
            to.push(std::mem::replace(&mut self.doc, d));
            if size != (self.doc.base.w, self.doc.base.h) {
                self.live = None;
            }
        }
        if self.sel.is_some_and(|s| self.find(s).is_none()) {
            self.sel = None;
        }
    }
    pub fn edited(&self) -> bool {
        !self.undo.is_empty()
    }
    /// Put new capture pixels under the existing annotations.
    pub fn swap_base(&mut self, img: Image, moved: Option<(i32, i32)>) {
        if let Some((dx, dy)) = moved {
            self.doc.anns.iter_mut().for_each(|a| a.shift(-dx as f32, -dy as f32));
        }
        self.doc.base = img;
        self.live = None;
    }

    // ---- selection ----
    fn find(&self, id: u64) -> Option<usize> {
        self.doc.anns.iter().position(|a| a.id == id)
    }
    fn selected(&self) -> Option<&Ann> {
        self.sel.and_then(|s| self.find(s)).map(|i| &self.doc.anns[i])
    }
    fn selected_mut(&mut self) -> Option<&mut Ann> {
        let i = self.find(self.sel?)?;
        Some(&mut self.doc.anns[i])
    }
    fn subject(&self) -> Tool {
        self.selected().map_or(self.tool, |a| a.tool)
    }
    fn style(&self) -> Style {
        match self.selected() {
            Some(a) => a.style.clone(),
            None => self.tool_style(self.tool),
        }
    }
    fn tool_style(&self, t: Tool) -> Style {
        self.prefs.styles.get(&t).cloned().unwrap_or_else(|| Style::for_tool(t))
    }
    /// Change the style of the selection and of the tool's next object.
    fn restyle(&mut self, continuing: bool, f: impl Fn(&mut Style)) {
        let t = self.subject();
        if self.selected().is_some() {
            if !continuing || self.before.is_none() {
                self.keep();
                self.before = Some(self.doc.clone());
            }
            if let Some(a) = self.selected_mut() {
                f(&mut a.style);
            }
            self.fit_text();
        }
        let old = self.tool_style(t);
        let mut s = old.clone();
        f(&mut s);
        // Plain ink tools share colour and width, as in the original.
        const INK: [Tool; 5] = [Tool::Rect, Tool::Ellipse, Tool::Line, Tool::Arrow, Tool::Pen];
        if INK.contains(&t) {
            for o in INK {
                let mut n = self.tool_style(o);
                n.color = s.color;
                n.width = s.width;
                self.prefs.styles.insert(o, n);
            }
        }
        self.prefs.styles.insert(t, s);
    }
    pub fn pick(&mut self, t: Tool, preset: u8) {
        self.finish_text();
        self.live = None;
        self.pop = Pop::None;
        self.tool = t;
        self.preset = preset;
        if t != Tool::Select {
            self.sel = None;
        }
        let g = GROUPS.iter().position(|g| g.iter().any(|c| c.0 == t));
        if let Some(g) = g {
            if let Some(i) = GROUPS[g].iter().position(|c| c.0 == t && c.4 == preset) {
                self.prefs.groups.insert(g, i);
            }
        }
        match t {
            Tool::Image => self.pop = Pop::Image,
            Tool::Emoji => self.pop = Pop::Emoji,
            Tool::Cursor => self.pop = Pop::Cursor,
            _ => {}
        }
    }
    fn new_ann(&mut self, t: Tool, p: P) -> Ann {
        let mut s = self.tool_style(t);
        match (t, self.preset) {
            (Tool::Rect, 1) => s.radius = s.radius.max(14.0),
            (Tool::Rect, 0) => s.radius = 0.0,
            (Tool::Rect | Tool::Ellipse, 2) => s.fill = s.color,
            (Tool::Arrow, 2 | 3) => s.arrow = 2,
            (Tool::Remove, n) => s.text_only = n == 1,
            (Tool::Arrow, _) if s.arrow == 2 => s.arrow = 0,
            _ => {}
        }
        if matches!(t, Tool::Rect | Tool::Ellipse) && self.preset != 2 && s.fill == s.color {
            s.fill = [0.0; 4];
        }
        let id = self.next_id;
        self.next_id += 1;
        let mut a = Ann::new(id, t, s, p);
        if t == Tool::Step {
            a.number = self.doc.anns.iter().filter(|a| a.tool == Tool::Step).map(|a| a.number).max().unwrap_or(0) + 1;
        }
        a
    }
    pub fn insert_image(&mut self, img: Image, tool: Tool, at: Option<P>) {
        let b = &self.doc.base;
        let c = at.unwrap_or((b.w as f32 / 2.0, b.h as f32 / 2.0));
        let k = if tool == Tool::Image { (b.w as f32 * 0.8 / img.w as f32).min(b.h as f32 * 0.8 / img.h as f32).min(1.0) } else { 1.0 };
        let (w, h) = (img.w as f32 * k, img.h as f32 * k);
        self.keep();
        let mut a = self.new_ann(tool, (c.0 - w / 2.0, c.1 - h / 2.0));
        a.style.width = 0.0;
        a.pts[1] = (c.0 + w / 2.0, c.1 + h / 2.0);
        a.img = Some(Picture(Arc::new(img)));
        self.add(a);
    }
    fn add(&mut self, a: Ann) {
        self.sel = Some(a.id);
        self.doc.anns.push(a);
        self.tool = Tool::Select;
        self.pop = Pop::None;
    }

    // ---- text ----
    fn start_text(&mut self, id: u64, fresh: bool) {
        if let Some(i) = self.find(id) {
            let mut edit = TextEdit::new(&self.doc.anns[i].text);
            if !fresh {
                edit.select_all();
            }
            self.sel = Some(id);
            self.typing = Some(Typing { id, edit, fresh });
        }
    }
    pub fn finish_text(&mut self) {
        let Some(t) = self.typing.take() else { return };
        let Some(i) = self.find(t.id) else { return };
        let old = self.doc.anns[i].text.clone();
        if t.edit.text.trim().is_empty() && self.doc.anns[i].tool == Tool::Text {
            self.doc.anns.remove(i);
            self.sel = None;
            if t.fresh {
                self.undo.pop();
            }
        } else if old != t.edit.text {
            if !t.fresh {
                self.keep();
            }
            self.doc.anns[i].text = t.edit.text;
        }
        self.fit_text();
    }
    /// An automatic text box follows its text.
    fn fit_text(&mut self) {
        let live = self.typing.as_ref().map(|t| (t.id, t.edit.text.clone()));
        for a in self.doc.anns.iter_mut().filter(|a| a.tool == Tool::Text && a.auto) {
            let text = live.as_ref().filter(|l| l.0 == a.id).map_or(a.text.as_str(), |l| l.1.as_str());
            let (w, h) = gpu().measure(if text.is_empty() { " " } else { text }, &a.style.font());
            a.pts[1] = (a.pts[0].0 + w.max(8.0) + 2.0, a.pts[0].1 + h);
        }
    }

    // ---- canvas events ----
    fn handles(&self) -> Vec<(Drag, P)> {
        let Some(a) = self.selected() else { return vec![] };
        let b = a.bounds();
        let mut v = vec![];
        if a.tool.curved() {
            v.push((Drag::Handle(0), a.pts[0]));
            v.push((Drag::Handle(1), a.pts[1]));
            if a.tool != Tool::Ruler && (a.style.arrow != 1 || a.tool == Tool::Line) {
                v.push((Drag::Curve, a.curve.unwrap_or(a.mid())));
            }
        } else {
            if a.tool != Tool::Step {
                for (i, (x, y)) in [(0.0, 0.0), (0.5, 0.0), (1.0, 0.0), (1.0, 0.5), (1.0, 1.0), (0.5, 1.0), (0.0, 1.0), (0.0, 0.5)].into_iter().enumerate() {
                    v.push((Drag::Handle(i), rotate((b.x + b.w * x, b.y + b.h * y), b.center(), a.rot)));
                }
                v.push((Drag::Rotate, rotate((b.cx(), b.y - 26.0 / self.zoom), b.center(), a.rot)));
            }
            if matches!(a.tool, Tool::Balloon | Tool::Step) {
                let d = a.tail.unwrap_or((b.r() + 10.0 / self.zoom, b.b() + 10.0 / self.zoom));
                v.push((Drag::Tail, if a.tail.is_some() { rotate(d, b.center(), a.rot) } else { d }));
            }
        }
        v
    }
    fn at_handle(&self, p: P, s: f32) -> Option<Drag> {
        self.handles().into_iter().rev().find(|(_, h)| dist(self.to_win(*h), p) <= 9.0 * s).map(|h| h.0)
    }
    fn top_at(&self, p: P) -> Option<u64> {
        self.doc.anns.iter().rev().find(|a| a.hit(p, 5.0 / self.zoom)).map(|a| a.id)
    }
    fn typing_at(&mut self, p: P) -> bool {
        let q = self.to_img(p);
        let Some(t) = &self.typing else { return false };
        let Some(i) = self.find(t.id) else { return false };
        let a = &self.doc.anns[i];
        let b = a.bounds();
        let q = rotate(q, b.center(), -a.rot);
        if !b.inset(-4.0 / self.zoom).has(q) {
            return false;
        }
        let l = text_layout(a, &t.edit.text);
        let r = text_area(a);
        let i = t.edit.hit(&l, q.0 - r.x, q.1 - r.y);
        let edit = &mut self.typing.as_mut().unwrap().edit;
        edit.caret = i;
        if self.drag != Drag::Caret && !shift() {
            edit.anchor = i;
        }
        true
    }
    pub fn event(&mut self, ev: &Ev, scale: f32) {
        let view = self.view();
        if let Some(l) = &mut self.live {
            let (z, o) = view;
            let q = ((self.mouse.0 - o.0) / z - self.doc.origin.0 as f32, (self.mouse.1 - o.1) / z - self.doc.origin.1 as f32);
            if let Ev::Move(p) = ev {
                self.mouse = *p;
            }
            if matches!(ev, Ev::Key(VK_ESCAPE) | Ev::Key(VK_T)) {
                self.live = None;
                return;
            }
            if l.event(ev, q) {
                return;
            }
        }
        match ev {
            Ev::Move(p) => self.moved(*p),
            Ev::Down(b) => self.pressed(*b, scale),
            Ev::Up(b) => {
                if *b != Btn::Right {
                    self.released()
                }
            }
            Ev::Double => {
                if let Some(a) = self.selected() {
                    if a.tool.texty() && self.typing.is_none() {
                        let id = a.id;
                        self.drag = Drag::None;
                        self.start_text(id, false);
                    } else if let Some(t) = &mut self.typing {
                        // Select the word under the caret.
                        t.edit.anchor = t.edit.caret;
                        t.edit.select_word();
                    }
                }
                self.double_drag();
            }
            Ev::Wheel(dx, dy) => {
                if ctrl() {
                    // A mouse sends whole steps, a pinch sends many small parts.
                    let mut z = (self.zoom * (dy * 0.24).exp()).clamp(0.1, 16.0);
                    if dy.abs() >= 1.0 && (self.zoom - 1.0) * (z - 1.0) < 0.0 {
                        z = 1.0;
                    }
                    self.zoom_to(self.mouse, z);
                } else {
                    // A horizontal wheel counts to the right, a vertical wheel counts up.
                    let (x, y) = if shift() { (dy - dx, 0.0) } else { (-dx, *dy) };
                    let step = 100.0 * scale;
                    let pan = self.settle(self.zoom, (self.pan.0 + x * step, self.pan.1 + y * step));
                    // A touchpad sends small parts. The picture then stays under the fingers, with no delay.
                    if self.goal.is_none() && dx.abs().max(dy.abs()) < 1.0 { self.pan = pan } else { self.glide(self.zoom, pan) }
                }
            }
            Ev::Pinch(f) => self.zoom_to(self.mouse, (self.zoom * f).clamp(0.1, 16.0)),
            Ev::Char(c) => {
                if let Some(t) = &mut self.typing {
                    if !ctrl() || alt() {
                        t.edit.insert(&c.to_string());
                        self.fit_text();
                    }
                }
            }
            Ev::Key(k) => self.key(*k),
            Ev::KeyUp(VK_SPACE) => self.space = false,
            _ => {}
        }
    }
    /// A double tap that stays down moves the picture, with every tool that does not place something on a click.
    fn double_drag(&mut self) {
        let free = match self.drag {
            Drag::None => self.tool == Tool::Ruler,
            Drag::Area(..) => true,
            Drag::New => !self.tool.texty() && self.tool != Tool::Step,
            _ => false,
        };
        if !free {
            return;
        }
        if self.drag == Drag::New {
            // Take back what the two taps drew. A pen leaves a dot for each.
            let dot = |a: &Ann, t: Tool, q: P, d: f32| a.tool == t && a.pts.iter().all(|p| dist(*p, q) < d);
            let near = 6.0 / self.zoom;
            for _ in 0..2 {
                if self.doc.anns.last().is_some_and(|a| dot(a, self.tool, self.grab, near)) {
                    self.doc.anns.pop();
                    self.undo.pop();
                }
            }
            self.sel = None;
        }
        self.drag = Drag::Pan;
        self.last = self.mouse;
    }
    /// The distance under the pointer with the ruler.
    fn measured(&mut self) -> Option<Ann> {
        let (from, to) = crate::ann::measure(&self.doc.base, self.to_img(self.mouse), self.preset == 0)?;
        let mut a = self.new_ann(Tool::Ruler, from);
        a.pts = vec![from, to];
        Some(a)
    }
    /// Make the canvas larger and put another picture on it, at the right or below.
    pub fn add_capture(&mut self, img: Image) {
        const GAP: i32 = 24;
        self.finish_text();
        let (w, h) = (self.doc.base.w, self.doc.base.h);
        let (right, below) = ((w + GAP + img.w, h.max(img.h)), (w.max(img.w), h + GAP + img.h));
        // Take the shape that is nearer to a screen.
        let long = |s: (i32, i32)| (s.0 as f32 / 1.6).max(s.1 as f32);
        let side = long(right) <= long(below);
        let (nw, nh) = if side { right } else { below };
        if nw > crate::img::MAX_SIDE || nh > crate::img::MAX_SIDE || nw as i64 * nh as i64 > crate::img::MAX_PIXELS {
            return self.say(tr("This size is not supported"));
        }
        self.keep();
        let mut out = Image::filled(nw, nh, [255; 4]);
        // Transparent corners of a window show the canvas.
        for (p, x, y) in [(&self.doc.base, 0, 0), (&img, if side { w + GAP } else { 0 }, if side { 0 } else { h + GAP })] {
            out.blit(&p.over_white(), x, y);
        }
        self.doc.replace(out, |p| p);
        self.live = None;
        self.sel = None;
        self.fit(true);
    }
    fn pressed(&mut self, b: Btn, scale: f32) {
        let p = self.mouse;
        if b == Btn::Middle || (b == Btn::Left && self.space) {
            self.drag = Drag::Pan;
            self.last = p;
            return;
        }
        if b == Btn::Right {
            return;
        }
        if self.pop != Pop::None {
            self.pop = Pop::None;
        }
        if self.typing.is_some() && self.typing_at(p) {
            self.drag = Drag::Caret;
            return;
        }
        let q = self.to_img(p);
        self.grab = q;
        self.last = p;
        if let Some(d) = self.at_handle(p, scale) {
            self.finish_text();
            self.before = Some(self.doc.clone());
            self.orig = self.selected().cloned();
            self.drag = d;
            return;
        }
        let was_typing = self.typing.is_some();
        self.finish_text();
        let hit = self.top_at(q);
        // The active selection moves with any tool. Otherwise only Select picks objects.
        let grab = match self.tool {
            Tool::Select => hit,
            Tool::Text | Tool::Balloon => {
                let id = hit.filter(|h| self.find(*h).is_some_and(|i| self.doc.anns[i].tool.texty()));
                if let Some(id) = id {
                    self.start_text(id, false);
                    return;
                }
                None
            }
            _ => self.sel.filter(|s| hit == Some(*s)),
        };
        if let Some(id) = grab {
            self.sel = Some(id);
            self.before = Some(self.doc.clone());
            self.orig = self.selected().cloned();
            self.drag = Drag::Move;
            return;
        }
        self.sel = None;
        match self.tool {
            // Nothing under the pointer: the drag moves the picture.
            Tool::Select => self.drag = Drag::Pan,
            Tool::Crop | Tool::CutOut | Tool::Clone => self.drag = Drag::Area(q, q),
            Tool::Image | Tool::Emoji | Tool::Cursor => self.tool = Tool::Select,
            Tool::Text if was_typing => {}
            Tool::Ruler => {
                if let Some(a) = self.measured() {
                    // The second click of a double click measures the same.
                    if self.doc.anns.last().is_none_or(|b| b.tool != Tool::Ruler || b.pts != a.pts) {
                        self.keep();
                        self.doc.anns.push(a);
                    }
                }
            }
            t => {
                self.keep();
                let mut a = self.new_ann(t, q);
                if t == Tool::Eraser {
                    let b = &self.doc.base;
                    let c = b.at((q.0 as i32).clamp(0, b.w - 1), (q.1 as i32).clamp(0, b.h - 1));
                    a.style.color = [c[2] as f32 / 255.0, c[1] as f32 / 255.0, c[0] as f32 / 255.0, 1.0];
                }
                self.sel = Some(a.id);
                self.doc.anns.push(a);
                self.drag = Drag::New;
            }
        }
    }
    fn moved(&mut self, p: P) {
        self.mouse = p;
        let q = self.to_img(p);
        if q.0 >= 0.0 && q.1 >= 0.0 && q.0 < self.doc.base.w as f32 && q.1 < self.doc.base.h as f32 && self.area.has(p) {
            let v = self.doc.base.at(q.0 as i32, q.1 as i32);
            self.spot = rgb((v[2] as u32) << 16 | (v[1] as u32) << 8 | v[0] as u32);
        }
        let (dx, dy) = (q.0 - self.grab.0, q.1 - self.grab.1);
        let grab = self.grab;
        let snap = |a: P, q: P| {
            if !shift() {
                return q;
            }
            let (l, t) = (dist(a, q), (q.1 - a.1).atan2(q.0 - a.0));
            let t = (t / std::f32::consts::FRAC_PI_4).round() * std::f32::consts::FRAC_PI_4;
            (a.0 + l * t.cos(), a.1 + l * t.sin())
        };
        let square = |a: P, q: P| {
            if !shift() {
                return q;
            }
            let d = (q.0 - a.0).abs().max((q.1 - a.1).abs());
            (a.0 + d * (q.0 - a.0).signum(), a.1 + d * (q.1 - a.1).signum())
        };
        match self.drag {
            Drag::None => {}
            Drag::Pan => {
                let (z, o) = self.view();
                self.zoom = z;
                self.pan = self.settle(z, (o.0 + p.0 - self.last.0, o.1 + p.1 - self.last.1));
                self.goal = None;
                self.last = p;
            }
            Drag::Caret => {
                self.typing_at(p);
            }
            Drag::Area(a, _) => self.drag = Drag::Area(a, q),
            Drag::New => {
                let zoom = self.zoom;
                let Some(a) = self.selected_mut() else { return };
                match a.tool {
                    Tool::Step => a.tail = (dist(a.pts[0], q) > a.step_radius()).then_some(q),
                    Tool::Highlighter if shift() => {
                        a.pts.truncate(1);
                        a.pts.push((q.0, grab.1));
                    }
                    t if t.freehand() => {
                        if shift() {
                            a.pts.truncate(1);
                            a.pts.push(snap(grab, q));
                        } else if dist(*a.pts.last().unwrap(), q) >= 1.5 / zoom {
                            a.pts.push(q);
                        }
                    }
                    t if t.curved() => a.pts[1] = snap(grab, q),
                    _ => {
                        a.pts[1] = square(grab, q);
                        if a.tool == Tool::Text && dist(a.pts[0], q) > 12.0 / zoom {
                            a.auto = false;
                        }
                    }
                }
            }
            Drag::Move => {
                let Some(mut o) = self.orig.clone() else { return };
                let (dx, dy) = if shift() { if dx.abs() > dy.abs() { (dx, 0.0) } else { (0.0, dy) } } else { (dx, dy) };
                o.shift(dx, dy);
                if let Some(a) = self.selected_mut() {
                    *a = o;
                }
            }
            Drag::Tail => {
                let Some(a) = self.selected_mut() else { return };
                let b = a.bounds();
                let t = rotate(q, b.center(), -a.rot);
                a.tail = (!b.has(t)).then_some(t);
            }
            Drag::Curve => {
                let tol = 6.0 / self.zoom;
                let Some(a) = self.selected_mut() else { return };
                a.curve = (seg_dist(q, a.pts[0], a.pts[1]) > tol).then_some(q);
            }
            Drag::Rotate => {
                let Some(a) = self.selected_mut() else { return };
                let c = a.bounds().center();
                let d = (q.1 - c.1).atan2(q.0 - c.0).to_degrees() + 90.0;
                let step = if shift() { 15.0 } else { 1.0 };
                let d = (d / step).round() * step;
                a.rot = if d.rem_euclid(360.0) < 2.0 || d.rem_euclid(360.0) > 358.0 { 0.0 } else { d.rem_euclid(360.0) };
            }
            Drag::Handle(i) => {
                let Some(o) = self.orig.clone() else { return };
                let Some(a) = self.selected_mut() else { return };
                if o.tool.curved() {
                    a.pts[i] = snap(o.pts[1 - i], q);
                    if let Some(c) = o.curve {
                        // Keep the bend relative to the line.
                        let (m0, m1) = (o.mid(), a.mid());
                        a.curve = Some((c.0 + m1.0 - m0.0, c.1 + m1.1 - m0.1));
                    }
                    return;
                }
                let b = o.bounds();
                let c0 = b.center();
                let q = rotate(q, c0, -o.rot);
                let (mut l, mut t, mut r, mut bt) = (b.x, b.y, b.r(), b.b());
                if [0, 6, 7].contains(&i) {
                    l = q.0;
                }
                if [2, 3, 4].contains(&i) {
                    r = q.0;
                }
                if [0, 1, 2].contains(&i) {
                    t = q.1;
                }
                if [4, 5, 6].contains(&i) {
                    bt = q.1;
                }
                let picture = matches!(o.tool, Tool::Image | Tool::Emoji | Tool::Cursor);
                if i % 2 == 0 && (shift() != picture) && b.w > 0.0 && b.h > 0.0 {
                    let k = ((r - l).abs() / b.w).max((bt - t).abs() / b.h);
                    let (w, h) = (b.w * k, b.h * k);
                    if [0, 6].contains(&i) { l = r - w } else { r = l + w }
                    if [0, 2].contains(&i) { t = bt - h } else { bt = t + h }
                }
                let n = RectF::from_points((l, t), (r, bt));
                let (fx, fy) = (l > r, t > bt);
                let map = |p: P| {
                    let u = |v: f32, a: f32, s: f32, na: f32, ns: f32, f: bool| {
                        let k = if s > 0.0 { (v - a) / s } else { 0.0 };
                        na + if f { 1.0 - k } else { k } * ns
                    };
                    (u(p.0, b.x, b.w, n.x, n.w, fx), u(p.1, b.y, b.h, n.y, n.h, fy))
                };
                *a = o.clone();
                a.pts.iter_mut().for_each(|p| *p = map(*p));
                a.auto = false;
                // Rotation turns around the new centre; move the box so the fixed corner stays.
                let c1 = n.center();
                let w = rotate(c1, c0, o.rot);
                let tail = a.tail;
                a.shift(w.0 - c1.0, w.1 - c1.1);
                a.tail = tail;
            }
        }
    }
    fn released(&mut self) {
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        match drag {
            Drag::New => {
                let Some(a) = self.selected().cloned() else { return };
                let size = dist(a.pts[0], *a.pts.last().unwrap());
                if a.tool.texty() {
                    let small = size < 12.0 / self.zoom;
                    if let Some(m) = self.selected_mut() {
                        let r = RectF::from_points(m.pts[0], m.pts[1]);
                        m.pts = vec![(r.x, r.y), (r.r(), r.b())];
                        if m.tool == Tool::Balloon {
                            if small {
                                m.pts[1] = (r.x + 200.0, r.y + 80.0);
                            }
                            let b = m.bounds();
                            m.tail = Some((b.cx(), b.b() + 30.0));
                        }
                    }
                    self.fit_text();
                    self.start_text(a.id, true);
                } else if a.tool.boxed() || a.tool.curved() {
                    if size < 3.0 / self.zoom {
                        // A click without a drag makes nothing.
                        self.doc.anns.pop();
                        self.undo.pop();
                        self.sel = None;
                    } else {
                        let preset = self.preset;
                        if let Some(m) = self.selected_mut() {
                            if m.tool.boxed() {
                                let r = RectF::from_points(m.pts[0], m.pts[1]);
                                m.pts = vec![(r.x, r.y), (r.r(), r.b())];
                            }
                            if m.tool == Tool::Arrow && (preset == 1 || preset == 3) {
                                let (p, q) = (m.pts[0], m.pts[1]);
                                let c = m.mid();
                                m.curve = Some((c.0 + (q.1 - p.1) * 0.125, c.1 - (q.0 - p.0) * 0.125));
                            }
                        }
                    }
                } else {
                    // Freehand strokes and numbers do not stay selected.
                    self.sel = None;
                }
            }
            Drag::Move | Drag::Handle(_) | Drag::Rotate | Drag::Tail | Drag::Curve => {
                let moved = dist(self.last, self.mouse) > 1.0;
                if let Some(b) = self.before.take() {
                    if moved {
                        self.undo.push(b);
                        self.redo.clear();
                    } else {
                        self.doc = b;
                    }
                }
                self.orig = None;
            }
            Drag::Area(a, b) => {
                let r = RectF::from_points(a, b);
                if r.w.max(r.h) < 4.0 {
                    return;
                }
                let px = Rect::new(r.x.round() as i32, r.y.round() as i32, r.w.round() as i32, r.h.round() as i32);
                match self.tool {
                    Tool::Crop => {
                        self.keep();
                        self.doc.crop(px);
                        self.live = None;
                    }
                    Tool::CutOut => {
                        self.keep();
                        if r.w < r.h { self.doc.cut(px.x, px.r(), true) } else { self.doc.cut(px.y, px.b(), false) }
                        self.live = None;
                    }
                    _ => {
                        let i = self.doc.base.crop(px);
                        if !i.is_empty() {
                            self.insert_image(i, Tool::Clone, Some((r.cx() + 16.0, r.cy() + 16.0)));
                        }
                    }
                }
            }
            _ => {}
        }
        self.before = None;
    }
    fn delete(&mut self) {
        if let Some(i) = self.sel.and_then(|s| self.find(s)) {
            self.keep();
            self.doc.anns.remove(i);
            self.sel = None;
        }
    }
    fn paste(&mut self) {
        if let Some(i) = crate::clip::image() {
            self.insert_image(i, Tool::Image, None);
        } else if let Some(mut a) = self.clipboard.clone() {
            self.keep();
            a.id = self.next_id;
            self.next_id += 1;
            a.shift(16.0, 16.0);
            self.clipboard = Some(a.clone());
            self.add(a);
        } else if let Some(t) = crate::clip::text().filter(|t| !t.trim().is_empty()) {
            self.keep();
            let c = (self.doc.base.w as f32 / 4.0, self.doc.base.h as f32 / 3.0);
            let mut a = self.new_ann(Tool::Text, c);
            a.text = t;
            self.add(a);
            self.fit_text();
        }
    }
    /// 2 front, 1 forward, -1 backward, -2 back.
    fn order(&mut self, by: i32) {
        let Some(i) = self.sel.and_then(|s| self.find(s)) else { return };
        self.keep();
        let a = self.doc.anns.remove(i);
        let n = self.doc.anns.len();
        let to = match by {
            2 => n,
            1 => (i + 1).min(n),
            -1 => i.saturating_sub(1),
            _ => 0,
        };
        self.doc.anns.insert(to, a);
    }
    pub fn key(&mut self, k: VIRTUAL_KEY) {
        if let Some(t) = &mut self.typing {
            match k {
                VK_ESCAPE => {
                    // Esc drops the change; a new empty box goes away.
                    let t = self.typing.take().unwrap();
                    if t.fresh {
                        if let Some(d) = self.undo.pop() {
                            self.doc = d;
                        }
                        self.sel = None;
                    }
                    self.fit_text();
                }
                VK_RETURN if ctrl() => self.finish_text(),
                VK_UP | VK_DOWN => {
                    if let Some(a) = self.doc.anns.iter().find(|a| a.id == t.id) {
                        let l = text_layout(a, &t.edit.text);
                        t.edit.vertical(&l, if k == VK_UP { -1.0 } else { 1.0 });
                    }
                }
                k => {
                    t.edit.key(k, true);
                    self.fit_text();
                }
            }
            return;
        }
        let (c, s) = (ctrl(), shift());
        if c {
            match k {
                VK_Z => self.step_history(!s),
                VK_Y => self.step_history(false),
                VK_C if !s => self.acts.push(Act::Copy),
                VK_C => self.clipboard = self.selected().cloned(),
                VK_X => {
                    self.clipboard = self.selected().cloned();
                    self.delete();
                }
                VK_V => self.paste(),
                VK_D => {
                    if let Some(a) = self.selected().cloned() {
                        self.keep();
                        let mut a = Ann { id: self.next_id, ..a };
                        self.next_id += 1;
                        a.shift(12.0, 12.0);
                        self.add(a);
                    }
                }
                VK_S => self.acts.push(if s { Act::SaveAs } else { Act::Save }),
                VK_P => self.acts.push(if s { Act::Print } else { Act::Pin }),
                VK_O => self.acts.push(Act::Open),
                VK_N => self.acts.push(Act::New),
                VK_F if s => self.flatten(),
                VK_0 | VK_NUMPAD0 => self.fit(true),
                VK_1 | VK_NUMPAD1 => self.zoom_to(self.room().center(), 1.0),
                VK_OEM_PLUS | VK_ADD => self.zoom_step(self.room().center(), true),
                VK_OEM_MINUS | VK_SUBTRACT => self.zoom_step(self.room().center(), false),
                _ => {}
            }
            return;
        }
        let nudge = if s { 10.0 } else { 1.0 };
        match k {
            VK_SPACE => self.space = true,
            VK_TAB if !self.in_place => {
                let text = hex(self.spot).to_uppercase();
                match crate::clip::set_text(&text) {
                    Ok(()) => self.say(format!("{} {text}", tr("Copied"))),
                    Err(e) => self.say(format!("{e:#}")),
                }
            }
            VK_ESCAPE => {
                if self.pop != Pop::None {
                    self.pop = Pop::None;
                } else if self.fx.is_some() {
                    self.fx = None;
                } else if self.sel.is_some() {
                    self.sel = None;
                } else if self.tool == Tool::Ruler {
                    self.pick(Tool::Select, 0);
                } else {
                    self.acts.push(Act::Cancel);
                }
            }
            VK_RETURN => self.acts.push(Act::Confirm),
            VK_DELETE if s => self.clear(),
            VK_DELETE | VK_BACK => self.delete(),
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN if self.sel.is_some() => {
                self.keep();
                let (dx, dy) = match k {
                    VK_LEFT => (-nudge, 0.0),
                    VK_RIGHT => (nudge, 0.0),
                    VK_UP => (0.0, -nudge),
                    _ => (0.0, nudge),
                };
                if let Some(a) = self.selected_mut() {
                    a.shift(dx, dy);
                }
            }
            VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN => self.pick(Tool::Ruler, matches!(k, VK_LEFT | VK_RIGHT) as u8),
            VK_HOME => self.order(2),
            VK_END => self.order(-2),
            VK_PRIOR => self.order(1),
            VK_NEXT => self.order(-1),
            VK_Z => self.step_history(true),
            VK_X => {
                // Size, as canvas size in ShareX.
                self.open(Pop::More, RectF::default());
            }
            VK_Q => self.open(Pop::Color(0), RectF::default()),
            VK_T if s => self.toggle_ocr(),
            VK_F if s => self.toggle_fx(),
            _ => {
                let Some(ch) = char::from_u32(k.0 as u32).filter(|c| c.is_ascii_uppercase()) else { return };
                let want = if s { format!("Shift+{ch}") } else { ch.to_string() };
                if let Some(c) = GROUPS.iter().flat_map(|g| g.iter()).find(|c| c.3 == want) {
                    self.pick(c.0, c.4);
                }
            }
        }
    }
    fn clear(&mut self) {
        if !self.doc.anns.is_empty() {
            self.keep();
            self.doc.anns.clear();
            self.sel = None;
        }
    }
    fn flatten(&mut self) {
        self.finish_text();
        if !self.doc.plain() {
            self.keep();
            if let Err(e) = self.doc.flatten() {
                self.say(e.to_string());
            }
            self.sel = None;
        }
    }
    fn toggle_fx(&mut self) {
        self.finish_text();
        self.pop = Pop::None;
        self.fx = if self.fx.is_some() { None } else { Some(FxPanel::new()) };
    }
    fn toggle_ocr(&mut self) {
        if self.ocr == crate::config::OcrMode::Off {
            return;
        }
        self.finish_text();
        self.pop = Pop::None;
        self.sel = None;
        self.live = if self.live.is_some() { None } else { Some(LiveText::start(&self.doc.base, self.ocr == crate::config::OcrMode::Capture)) };
    }
    pub fn cursor(&self) -> PCWSTR {
        if self.live.is_some() {
            return IDC_IBEAM;
        }
        if self.space || self.drag == Drag::Pan {
            return IDC_SIZEALL;
        }
        if let Some(d) = self.at_handle(self.mouse, 1.0) {
            return match d {
                Drag::Handle(i) if self.selected().is_some_and(|a| !a.tool.curved() && a.rot == 0.0) => [IDC_SIZENWSE, IDC_SIZENS, IDC_SIZENESW, IDC_SIZEWE][i % 4],
                Drag::Rotate => IDC_HAND,
                _ => IDC_SIZEALL,
            };
        }
        let q = self.to_img(self.mouse);
        match self.tool {
            Tool::Select => if self.top_at(q).is_some() { IDC_SIZEALL } else { IDC_ARROW },
            Tool::Text => IDC_IBEAM,
            _ => IDC_CROSS,
        }
    }

    // ---- painting ----
    /// Draw the picture, its marks and the selection. Returns true while something moves.
    pub fn paint_canvas(&mut self, c: &Canvas, s: f32) -> bool {
        let moving = self.follow();
        let (z, pan) = self.view();
        let d = self.display();
        // An app with only its round corners cut shows the canvas there, not a white checkerboard.
        let b = &self.doc.base;
        let has_alpha = if self.doc.backdrop.on { self.doc.backdrop.clear } else { b.at(0, 0)[3] < 255 && b.at(b.w / 2, 0)[3] < 255 };
        if has_alpha && !self.in_place {
            let v = RectF::from_points((d.x.max(self.area.x), d.y.max(self.area.y)), (d.r().min(self.area.r()), d.b().min(self.area.b())));
            checker(c, v, 12.0 * s);
        }
        let f = self.frame_rect();
        let typing = self.typing.as_ref().map(|t| t.id);
        if let Some(img) = self.fx.as_ref().and_then(|p| p.preview()) {
            // The preview can have another size; keep its centre.
            let r = RectF::new(d.cx() - img.w as f32 * z / 2.0, d.cy() - img.h as f32 * z / 2.0, img.w as f32 * z, img.h as f32 * z);
            self.cache.image(c, img, r, z < 1.0);
        } else {
            c.with(Matrix3x2::translation(f.x, f.y) * Matrix3x2::scale(z, z) * Matrix3x2::translation(pan.0, pan.1), || {
                self.doc.draw(c, &self.cache, typing);
            });
        }
        // Ink above works in picture coordinates.
        let o = self.doc.origin;
        let m = Matrix3x2::translation(o.0 as f32, o.1 as f32) * Matrix3x2::scale(z, z) * Matrix3x2::translation(pan.0, pan.1);
        if let (Some(t), Some(a)) = (&self.typing, typing.and_then(|i| self.find(i)).map(|i| &self.doc.anns[i])) {
            let b = a.bounds();
            let turn = Matrix3x2::translation(-b.cx(), -b.cy()) * Matrix3x2::rotation(a.rot) * Matrix3x2::translation(b.cx(), b.cy());
            c.with(turn * m, || {
                let r = text_area(a);
                t.edit.draw(c, &text_layout(a, &t.edit.text), (r.x, r.y), a.style.text, self.theme.accent);
            });
        }
        if let Drag::Area(a, b) = self.drag {
            let (a, b) = (self.to_win(a), self.to_win(b));
            let mut r = RectF::from_points(a, b);
            if self.tool == Tool::CutOut {
                if r.w < r.h {
                    (r.y, r.h) = (d.y, d.h);
                } else {
                    (r.x, r.w) = (d.x, d.w);
                }
                c.fill(r, alpha(RED, 0.35));
            } else if self.tool == Tool::Crop {
                c.fill_outside(d, &[c.rrect_geometry(r, 0.0)], alpha(rgb(0), 0.5));
            }
            c.frame(r, 0.0, 3.0 * s, alpha(rgb(0), 0.45));
            c.frame(r, 0.0, 1.5 * s, rgb(0xffffff));
        }
        if let Some(l) = &mut self.live {
            let done = l.poll();
            c.with(m, || l.paint(c, (self.doc.base.w as f32, self.doc.base.h as f32), self.theme.accent, z));
            if let Some(m) = done {
                self.say(m);
            }
            if self.live.as_ref().is_some_and(|l| l.finished) {
                self.live = None;
            }
        }
        if self.tool == Tool::Ruler && self.sel.is_none() && self.drag == Drag::None && self.live.is_none() && self.area.has(self.mouse) {
            if let Some(a) = self.measured() {
                c.with(m, || crate::ann::draw(c, &self.doc.base, &a, &self.cache, false));
            }
        }
        if self.drag == Drag::New && !self.selected().is_some_and(|a| a.tool.boxed()) || self.fx.is_some() {
            return moving;
        }
        self.paint_handles(c, s);
        moving || self.typing.is_some() || self.live.as_ref().is_some_and(|l| l.busy())
    }
    fn paint_handles(&self, c: &Canvas, s: f32) {
        let Some(a) = self.selected() else { return };
        let accent = self.theme.accent;
        if !a.tool.curved() && a.tool != Tool::Step {
            let b = a.bounds();
            let p: Vec<P> = [(b.x, b.y), (b.r(), b.y), (b.r(), b.b()), (b.x, b.b())].into_iter().map(|p| self.to_win(rotate(p, b.center(), a.rot))).collect();
            let g = c.geometry(p[0], &[Seg::Line(p[1]), Seg::Line(p[2]), Seg::Line(p[3])], true);
            c.stroke_geo(&g, 3.0 * s, 0, false, alpha(rgb(0), 0.35));
            c.stroke_geo(&g, 1.5 * s, 0, false, accent);
        }
        for (d, p) in self.handles() {
            let p = self.to_win(p);
            let r = 4.5 * s;
            if d == Drag::Rotate {
                c.icon("rotate_right", RectF::new(p.0 - 8.0 * s, p.1 - 8.0 * s, 16.0 * s, 16.0 * s), 17.0 * s, 0.0, alpha(rgb(0), 0.5));
                c.icon("rotate_right", RectF::new(p.0 - 8.0 * s, p.1 - 8.0 * s, 16.0 * s, 16.0 * s), 14.0 * s, 0.0, rgb(0xffffff));
                continue;
            }
            c.circle(p, r + 1.5 * s, alpha(rgb(0), 0.35));
            c.circle(p, r, rgb(0xffffff));
            c.ring(p, r, 1.5 * s, if matches!(d, Drag::Tail | Drag::Curve) { rgb(0xff9f1c) } else { accent });
        }
    }

    fn open(&mut self, p: Pop, anchor: RectF) {
        self.finish_text();
        if self.pop == p {
            self.pop = Pop::None;
            return;
        }
        self.pop = p;
        self.pop_anchor = if anchor.w > 0.0 { anchor } else { self.bar.map_or(anchor, |b| RectF::new(b.cx(), b.y, 1.0, b.h)) };
        self.popup_key += 1;
        self.font_list = false;
        if let Pop::Color(w) = p {
            self.hsv = rgb_hsv(self.color_slot(w));
        }
    }
    fn slots(&self) -> Vec<u8> {
        let t = self.subject();
        let mut v = vec![];
        if t.stroke() || t == Tool::Marker {
            v.push(0);
        }
        if t.fills() {
            v.push(1);
        }
        if t.texty() || t == Tool::Step {
            v.push(2);
        }
        if v.is_empty() {
            v.push(0);
        }
        v
    }
    fn color_slot(&self, w: u8) -> Color {
        let s = self.style();
        [s.color, s.fill, s.text][w.min(2) as usize]
    }
    fn main_slot(&self) -> u8 {
        match self.subject() {
            Tool::Text => 2,
            Tool::Step => 1,
            _ => 0,
        }
    }
    fn set_color(&mut self, w: u8, col: Color) {
        self.restyle(true, |s| match w {
            0 => s.color = col,
            1 => s.fill = col,
            _ => s.text = col,
        });
    }

    /// Toolbar and popups, in device-independent units.
    pub fn paint_ui(&mut self, ui: &mut Ui, c: &Canvas, w: &Rc<Window>) {
        let s = ui.scale;
        let t = self.theme;
        let area = RectF::new(self.area.x / s, self.area.y / s, self.area.w / s, self.area.h / s);
        let bounds = area.inset(8.0);
        if !ui.held() {
            self.before = if matches!(self.drag, Drag::None) { None } else { self.before.take() };
        }

        let cluster = if self.in_place { self.float_bar(ui, c, bounds) } else { self.dock_bar(ui, c, area) };
        self.paint_popup(ui, c, w, bounds, cluster);
        if let Some(mut p) = self.fx.take() {
            let h = w.hwnd.0 as isize;
            let keep = p.paint(ui, c, &t, area, &self.doc, |i| crate::editwin::ask_effect_file(h, i));
            if let Some(img) = p.take_result() {
                self.keep();
                let (ow, oh) = (self.doc.base.w as f32, self.doc.base.h as f32);
                let (nw, nh) = (img.w as f32, img.h as f32);
                self.doc.anns.clear();
                self.doc.backdrop.on = false;
                self.doc.replace(img, |p| (p.0 + (nw - ow) / 2.0, p.1 + (nh - oh) / 2.0));
                self.live = None;
                if !self.in_place && (ow, oh) != (nw, nh) {
                    self.fit(true);
                }
            }
            if keep {
                self.fx = Some(p);
            }
        }
        if let Some((m, since)) = &self.status {
            let ms = since.elapsed().as_millis() as f32;
            if ms > 2600.0 {
                self.status = None;
            } else {
                ui.animating = true;
                let a = ease(ms / 140.0).min(ease((2600.0 - ms) / 220.0));
                let f = ui_font(13.0);
                let tw = c.gpu.measure(m, &f).0 + 28.0;
                let r = RectF::new(area.cx() - tw / 2.0, area.y + 20.0 - (1.0 - a) * 6.0, tw, 32.0);
                c.layer(a, None, || {
                    c.rrect(r, 8.0, t.surface);
                    c.frame(r.inset(0.5), 7.5, 1.0, t.border);
                    c.text(m, r, &f, t.ink, Align::Center);
                });
            }
        }
    }
    /// The floating toolbar of the in-place editor. Returns the space it takes with the capture controls.
    fn float_bar(&mut self, ui: &mut Ui, c: &Canvas, bounds: RectF) -> RectF {
        let s = ui.scale;
        let t = self.theme;
        // One entry per control; `None` is a divider.
        #[derive(Clone, Copy, PartialEq)]
        enum It {
            Group(usize),
            Color,
            Width,
            Style,
            Undo,
            Redo,
            Ocr,
            Fx,
            Frame,
            More,
            Cancel,
            Save,
            Ok,
            Gap,
        }
        let subject = self.subject();
        let has_style = subject != Tool::Select && !matches!(subject, Tool::Crop | Tool::CutOut | Tool::Clone) || self.sel.is_some();
        let mut items: Vec<It> = (0..GROUPS.len()).map(It::Group).collect();
        items.push(It::Gap);
        items.push(It::Color);
        items.push(It::Width);
        items.push(It::Style);
        items.extend([It::Gap, It::Undo, It::Redo, It::Gap]);
        if self.ocr != crate::config::OcrMode::Off {
            items.push(It::Ocr);
        }
        items.extend([It::Fx, It::Frame, It::More, It::Gap, It::Cancel]);
        if self.show_save {
            items.push(It::Save);
        }
        items.push(It::Ok);
        let width = |i: &It| match i {
            It::Gap => 9.0,
            It::Width => 44.0,
            _ => 34.0,
        };
        let natural: f32 = items.iter().map(width).sum::<f32>() + 10.0;
        let pw = natural.min(bounds.w);
        let mut rows = vec![vec![]];
        let mut x = 5.0;
        for i in items {
            if x + width(&i) > pw - 4.0 {
                rows.push(vec![]);
                x = 5.0;
            }
            rows.last_mut().unwrap().push((i, x));
            x += width(&i);
        }
        let ph = rows.len() as f32 * 36.0 + 6.0;
        let (aw, ah) = self.accessory;
        let gap = if ah > 0.0 { 6.0 } else { 0.0 };
        let (cw, ch) = (pw.max(aw), ph + gap + ah);
        let d = self.display();
        let d = RectF::new(d.x / s, d.y / s, d.w / s, d.h / s);
        // Follow the picture's lower right corner, or go above it when there is no room.
        let x = (d.r() - cw).clamp(bounds.x, (bounds.r() - cw).max(bounds.x));
        let below = d.b() + 9.0;
        let y = if below + ch <= bounds.b() {
            below
        } else if d.y - ch - 8.0 >= bounds.y {
            d.y - ch - 8.0
        } else {
            bounds.b() - ch
        };
        let y = y.max(bounds.y);
        // Ease the bar to its place, so it follows a resize without jumps.
        let goal = RectF::new(x + cw - pw, y, pw, ph);
        let now = match self.bar {
            Some(b) if (b.x - goal.x).abs() + (b.y - goal.y).abs() > 0.6 && self.drag == Drag::None => {
                ui.animating = true;
                RectF::new(b.x + (goal.x - b.x) * 0.35, b.y + (goal.y - b.y) * 0.35, goal.w, goal.h)
            }
            _ => goal,
        };
        self.bar = Some(now);
        self.accessory_at = RectF::new(now.r() - aw, now.b() + gap, aw, ah);
        let intro = ui.enter(id("editor bar"), true, 140.0);
        let bar = now.offset(0.0, (1.0 - intro) * 8.0);
        c.layer(intro, None, || {
            ui.panel(c, bar, &t);
            for (ri, row) in rows.iter().enumerate() {
                for (it, ix) in row {
                    let r = RectF::new(bar.x + ix, bar.y + 3.0 + ri as f32 * 36.0, width(it), 36.0);
                    match *it {
                        It::Gap => c.fill(RectF::new(r.cx(), r.y + 9.0, 1.0, 18.0), t.border),
                        It::Group(g) => self.group_button(ui, c, r, g),
                        It::Color => {
                            let w = self.main_slot();
                            let col = self.color_slot(w);
                            let open = matches!(self.pop, Pop::Color(_));
                            if ui.color_ring(c, r, &t, col, open, &format!("{} (Q)", tr("Color"))) {
                                self.open(Pop::Color(w), r);
                            }
                        }
                        It::Width => self.width_field(ui, c, r.inset(4.0)),
                        It::Style => {
                            if ui.icon(c, r, &t, "tune", 0.0, self.pop == Pop::Style, has_style, &tr("Style")) {
                                self.open(Pop::Style, r);
                            }
                        }
                        It::Undo => {
                            if ui.icon(c, r, &t, "undo", 0.0, false, !self.undo.is_empty(), &format!("{} (Ctrl+Z)", tr("Undo"))) {
                                self.step_history(true);
                            }
                        }
                        It::Redo => {
                            if ui.icon(c, r, &t, "redo", 0.0, false, !self.redo.is_empty(), &format!("{} (Ctrl+Y)", tr("Redo"))) {
                                self.step_history(false);
                            }
                        }
                        It::Ocr => {
                            if ui.icon(c, r, &t, "document_scanner", 0.0, self.live.is_some(), true, &format!("{} (Shift+T)", tr("Live text (O)").replace(" (O)", ""))) {
                                self.toggle_ocr();
                            }
                        }
                        It::Fx => {
                            if ui.icon(c, r, &t, "auto_fix_high", 0.0, self.fx.is_some(), true, &format!("{} (Shift+F)", tr("Effects"))) {
                                self.toggle_fx();
                            }
                        }
                        It::Frame => {
                            if ui.icon(c, r, &t, "wallpaper", 0.0, self.pop == Pop::Backdrop || self.doc.backdrop.on, true, &tr("Backdrop")) {
                                self.open(Pop::Backdrop, r);
                            }
                        }
                        It::More => {
                            if ui.icon(c, r, &t, "more_horiz", 0.0, self.pop == Pop::More, true, &if self.pop == Pop::More { String::new() } else { tr("More") }) {
                                self.resize_text = [self.doc.base.w.to_string(), self.doc.base.h.to_string()];
                                self.open(Pop::More, r);
                            }
                        }
                        It::Cancel => {
                            if ui.icon(c, r, &t, "close", 0.0, false, true, &format!("{} (Esc)", tr("Cancel"))) {
                                self.acts.push(Act::Cancel);
                            }
                        }
                        It::Save => {
                            if ui.icon(c, r, &t, "save", 0.0, false, true, &format!("{} (Ctrl+S)", tr("Save"))) {
                                self.acts.push(Act::Save);
                            }
                        }
                        It::Ok => {
                            if ui.icon(c, r, &t, "check", 0.0, false, true, &format!("{} (Enter)", tr("Capture"))) {
                                self.acts.push(Act::Confirm);
                            }
                        }
                    }
                }
            }
        });
        RectF::new(x, now.y, cw, ch)
    }
    fn width_field(&mut self, ui: &mut Ui, c: &Canvas, r: RectF) {
        let mut v = self.style().width;
        let old = v;
        if self.subject().stroke() && r.has(ui.mouse) && ui.wheel != 0.0 {
            v = (v + ui.wheel.signum()).clamp(0.0, 100.0);
        }
        let mut txt = format!("{v:.0}");
        if ui.field(c, r, &self.theme, id("width"), &mut txt, "") {
            v = txt.trim().parse::<f32>().unwrap_or(v).clamp(0.0, 100.0);
        }
        if v != old {
            self.restyle(false, |s| s.width = v);
        }
    }
    /// The bar at the top of an editor window, and the strip with the options of the tool. Returns the one that has the open popup.
    fn dock_bar(&mut self, ui: &mut Ui, c: &Canvas, area: RectF) -> RectF {
        let t = self.theme;
        let bar = RectF::new(0.0, 0.0, area.w, TOP);
        self.bar = Some(bar);
        self.controls.clear();
        ui.cover(bar);
        c.fill(bar, t.surface);
        c.fill(RectF::new(0.0, TOP - 1.0, bar.w, 1.0), alpha(t.border, 0.7));

        let info = self.info(c);
        let info_w = info.iter().map(|i| i.2).sum::<f32>() + 8.0;
        let (actions, tools) = (4.0 * 36.0 + 3.0 * 7.0, (BAR.len() + 1) as f32 * 38.0);
        // A narrow window loses the readouts.
        let show_info = 14.0 + actions + 20.0 + tools + info_w <= bar.w;
        let mut x = 14.0;
        let y = (TOP - 36.0) / 2.0;
        for (i, (icon, tip, act)) in [("content_copy", format!("{} (Ctrl+C)", tr("Copy image")), Act::Copy), ("save", format!("{} (Ctrl+S)", tr("Save")), Act::Save), ("push_pin", format!("{} (Ctrl+P)", tr("Pin")), Act::Pin), ("add_capture", tr("Add a capture"), Act::Add)].into_iter().enumerate() {
            if i > 0 {
                c.fill(RectF::new(x + 3.0, bar.cy() - 9.0, 1.0, 18.0), t.border);
                x += 7.0;
            }
            let r = RectF::new(x, y, 36.0, 36.0);
            self.controls.push(r);
            if ui.tool(c, r, &t, icon, 0.0, false, true, &tip) {
                self.acts.push(act);
            }
            x += 36.0;
        }
        // The tools sit in the middle of the window, or as near as the readouts allow.
        let end = if show_info { bar.w - info_w } else { bar.w - 12.0 };
        x = (bar.cx() - tools / 2.0).min(end - tools).max(x + 8.0).round();
        let busy = self.live.is_some() || self.fx.is_some();
        for g in BAR {
            let list = GROUPS[g];
            let cur = list[*self.prefs.groups.get(&g).unwrap_or(&0) % list.len()];
            let r = RectF::new(x, y, 38.0, 36.0);
            self.controls.push(r);
            let hint = if cur.3.is_empty() { tr(cur.2) } else { format!("{} ({})", tr(cur.2), cur.3) };
            let on = !busy && list.iter().any(|c| c.0 == self.tool);
            if ui.tool(c, r, &t, cur.1, if cur.0 == Tool::Line { -45.0 } else { 0.0 }, on, true, &hint) {
                self.pick(cur.0, cur.4);
            }
            x += 38.0;
        }
        let r = RectF::new(x, y, 38.0, 36.0);
        self.controls.push(r);
        if ui.tool(c, r, &t, "more_horiz", 0.0, self.pop == Pop::More, true, &if self.pop == Pop::More { String::new() } else { tr("More") }) {
            self.resize_text = [self.doc.base.w.to_string(), self.doc.base.h.to_string()];
            self.open(Pop::More, r);
        }
        if show_info {
            self.draw_info(c, RectF::new(0.0, 0.0, bar.w - 8.0, TOP), &info);
        }
        let strip = self.strip(ui, c, area);
        if self.pop_anchor.y < TOP { bar } else { strip }
    }
    /// The options of the current tool, over the lower edge of the picture. It fades while the user draws.
    fn strip(&mut self, ui: &mut Ui, c: &Canvas, area: RectF) -> RectF {
        let t = self.theme;
        let subject = self.subject();
        let shown = (self.tool != Tool::Select || self.sel.is_some()) && self.live.is_none() && self.fx.is_none();
        let k = ui.anim(id("strip"), (shown && self.drag == Drag::None) as u32 as f32, 130.0);
        let g = GROUPS.iter().position(|g| g.iter().any(|c| c.0 == self.tool)).unwrap_or(0);
        let kinds = if self.sel.is_none() && GROUPS[g].len() > 1 { GROUPS[g] } else { &[] };
        let colored = subject.stroke() || subject == Tool::Marker || subject.fills() || subject.texty() || subject == Tool::Step;
        let styled = !matches!(subject, Tool::Select | Tool::Crop | Tool::CutOut | Tool::Clone);
        let gap = 13.0;
        let parts = [
            kinds.len() as f32 * 36.0,
            if colored { INKS.len() as f32 * 26.0 + 34.0 } else { 0.0 },
            if subject.stroke() { 46.0 } else { 0.0 } + if styled { 36.0 } else { 0.0 },
            72.0,
        ];
        let w = parts.iter().filter(|w| **w > 0.0).map(|w| w + gap).sum::<f32>() - gap + 12.0;
        let p = RectF::new((area.cx() - w / 2.0).round(), area.b() - 60.0 + (1.0 - k) * 6.0, w, 44.0);
        if k <= 0.0 {
            return p;
        }
        c.layer(k, None, || {
            if shown {
                ui.cover(p);
            }
            c.rrect(p, 10.0, t.surface);
            c.frame(p.inset(0.5), 9.5, 1.0, t.border);
            let y = p.y + 4.0;
            let mut x = p.x + 6.0;
            let part = |x: &mut f32| {
                c.fill(RectF::new(*x + 6.0, p.cy() - 9.0, 1.0, 18.0), t.border);
                *x += gap;
            };
            for k in kinds {
                let hint = if k.3.is_empty() { tr(k.2) } else { format!("{} ({})", tr(k.2), k.3) };
                let on = self.tool == k.0 && self.preset == k.4;
                if ui.tool(c, RectF::new(x, y, 36.0, 36.0), &t, k.1, if k.0 == Tool::Line { -45.0 } else { 0.0 }, on, true, &hint) {
                    self.pick(k.0, k.4);
                }
                x += 36.0;
            }
            if !kinds.is_empty() {
                part(&mut x);
            }
            if colored {
                let slot = self.main_slot();
                let cur = self.color_slot(slot);
                for ink in INKS {
                    let col = rgb(ink);
                    let on = (0..4).all(|i| (col[i] - cur[i]).abs() < 0.004);
                    if ui.dot(c, RectF::new(x, y, 26.0, 36.0), &t, col, on, &hex(col).to_uppercase()) {
                        self.set_color(slot, col);
                    }
                    x += 26.0;
                }
                let r = RectF::new(x, y, 34.0, 36.0);
                let tip = format!("{} (Q)", tr("Color"));
                let open = matches!(self.pop, Pop::Color(_));
                if ui.color_ring(c, r, &t, cur, open, &tip) {
                    self.open(Pop::Color(slot), r);
                }
                x += 34.0;
                part(&mut x);
            }
            if subject.stroke() {
                self.width_field(ui, c, RectF::new(x + 2.0, p.cy() - 14.0, 40.0, 28.0));
                x += 46.0;
            }
            if styled {
                let r = RectF::new(x, y, 36.0, 36.0);
                if ui.tool(c, r, &t, "tune", 0.0, self.pop == Pop::Style, true, &tr("Style")) {
                    self.open(Pop::Style, r);
                }
                x += 36.0;
            }
            if styled || subject.stroke() {
                part(&mut x);
            }
            if ui.tool(c, RectF::new(x, y, 36.0, 36.0), &t, "undo", 0.0, false, !self.undo.is_empty(), &format!("{} (Ctrl+Z)", tr("Undo"))) {
                self.step_history(true);
            }
            if ui.tool(c, RectF::new(x + 36.0, y, 36.0, 36.0), &t, "redo", 0.0, false, !self.redo.is_empty(), &format!("{} (Ctrl+Y)", tr("Redo"))) {
                self.step_history(false);
            }
        });
        p
    }
    /// The readouts at the right of the bar: value, name, width.
    fn info(&self, c: &Canvas) -> Vec<(String, String, f32)> {
        [
            (hex(self.spot).to_uppercase(), tr("Tab to copy"), 62.0, "#DDDDDD"),
            (format!("{} \u{d7} {}", self.doc.base.w, self.doc.base.h), tr("Image size"), 30.0, "0000 \u{d7} 0000"),
            (format!("{:.0}%", self.zoom * 100.0), tr("Zoom"), 30.0, "0000%"),
        ]
        .into_iter()
        .map(|(v, n, pad, widest)| {
            // A fixed width, so the bar stays still while the values change.
            let w = c.gpu.measure(widest, &readout()).0.max(c.gpu.measure(&v, &readout()).0).max(c.gpu.measure(&n, &ui_font(11.0)).0);
            (v, n, w.ceil() + pad)
        })
        .collect()
    }
    fn draw_info(&self, c: &Canvas, bar: RectF, info: &[(String, String, f32)]) {
        let t = self.theme;
        let mut x = bar.r() - info.iter().map(|i| i.2).sum::<f32>();
        for (i, (v, n, w)) in info.iter().enumerate() {
            let at = if i == 0 { x + 36.0 } else { x + 15.0 };
            if i == 0 {
                let p = (x + 20.0, bar.cy());
                c.circle(p, 8.0, self.spot);
                c.ring(p, 7.5, 1.0, mix(t.ink, t.surface, 0.3));
            } else {
                c.fill(RectF::new(x, bar.cy() - 10.0, 1.0, 20.0), t.border);
            }
            c.text(v, RectF::new(at, bar.cy() - 16.0, *w, 16.0), &readout(), t.ink, Align::Left);
            c.text(n, RectF::new(at, bar.cy() - 1.0, *w, 15.0), &ui_font(11.0), t.muted, Align::Left);
            x += w;
        }
    }
    fn group_button(&mut self, ui: &mut Ui, c: &Canvas, r: RectF, g: usize) {
        let t = self.theme;
        let list = GROUPS[g];
        let cur = list[*self.prefs.groups.get(&g).unwrap_or(&0) % list.len()];
        let active = self.live.is_none() && self.fx.is_none() && list.iter().any(|c| c.0 == self.tool);
        let hint = if cur.3.is_empty() { tr(cur.2) } else { format!("{} ({})", tr(cur.2), cur.3) };
        let rot = if cur.0 == Tool::Line { -45.0 } else { 0.0 };
        if ui.icon(c, r, &t, cur.1, rot, active, true, &hint) {
            let again = active && self.tool == cur.0;
            if list.len() > 1 && (again || matches!(self.pop, Pop::Group(_)) && self.pop != Pop::Group(g)) {
                self.pick(cur.0, cur.4);
                self.open(Pop::Group(g), r);
            } else {
                self.pick(cur.0, cur.4);
                if list.len() > 1 && self.pop == Pop::None {
                    self.open(Pop::Group(g), r);
                }
                self.pop_anchor = r;
            }
        }
        if list.len() > 1 {
            // A small corner mark: more tools behind this button.
            let (x, y) = (r.r() - 7.0, r.b() - 7.0);
            c.fill_geo(&c.geometry((x, y - 4.0), &[Seg::Line((x, y)), Seg::Line((x - 4.0, y))], true), t.muted);
        }
    }

    fn paint_popup(&mut self, ui: &mut Ui, c: &Canvas, w: &Rc<Window>, bounds: RectF, cluster: RectF) {
        if self.pop == Pop::None {
            return;
        }
        let t = self.theme;
        let pop = self.pop;
        let (pw, ph) = match pop {
            Pop::Group(g) => (GROUPS[g].len() as f32 * 36.0 + 8.0, 44.0),
            Pop::Color(_) => (264.0, 286.0 + if self.slots().len() > 1 { 34.0 } else { 0.0 } + if self.hdr.is_some() { 32.0 } else { 0.0 }),
            Pop::Style => (300.0, self.style_rows() as f32 * 32.0 + 16.0 + if self.font_list { 240.0 } else { 0.0 }),
            Pop::Emoji => (12.0 * 34.0 + 12.0, 5.0 * 34.0 + 12.0),
            Pop::Cursor => (7.0 * 44.0 + 12.0, 2.0 * 44.0 + 12.0),
            Pop::Image => (210.0, 3.0 * 30.0 + 10.0),
            Pop::More => (290.0, if self.in_place { 554.0 } else { 512.0 }),
            Pop::Backdrop => (300.0, 388.0),
            Pop::None => return,
        };
        let a = ui.enter(id(("pop", self.popup_key)), true, 120.0);
        let ph = ph.min(bounds.h);
        let x = (self.pop_anchor.cx() - pw / 2.0).clamp(bounds.x, (bounds.r() - pw).max(bounds.x));
        let above = cluster.y - ph - 8.0;
        let y = if above >= bounds.y { above + (1.0 - a) * 6.0 } else { (cluster.b() + 8.0 - (1.0 - a) * 6.0).min(bounds.b() - ph) };
        let p = RectF::new(x, y, pw, ph);
        ui.overlay_popup(c, p, a, true, &t, |ui, c| match pop {
            Pop::Group(g) => {
                for (i, ch) in GROUPS[g].iter().enumerate() {
                    let r = RectF::new(p.x + 4.0 + i as f32 * 36.0, p.y + 4.0, 36.0, 36.0);
                    let on = self.tool == ch.0 && self.preset == ch.4;
                    let hint = if ch.3.is_empty() { tr(ch.2) } else { format!("{} ({})", tr(ch.2), ch.3) };
                    if ui.icon(c, r, &t, ch.1, if ch.0 == Tool::Line { -45.0 } else { 0.0 }, on, true, &hint) {
                        self.pick(ch.0, ch.4);
                    }
                }
            }
            Pop::Color(slot) => self.color_popup(ui, c, p, slot),
            Pop::Style => self.style_popup(ui, c, p),
            Pop::Emoji => {
                for (i, e) in EMOJI.split(' ').enumerate() {
                    let r = RectF::new(p.x + 6.0 + (i % 12) as f32 * 34.0, p.y + 6.0 + (i / 12) as f32 * 34.0, 34.0, 34.0);
                    let (hot, _, click) = ui.behave(id((e, "emoji")), r, true);
                    let h = ui.anim(id((e, "emoji")), hot as u32 as f32, 90.0);
                    c.rrect(r.inset(1.0), 6.0, alpha(t.hover, h));
                    let f = Font { family: "Segoe UI Emoji".into(), size: 19.0 + 3.0 * h, weight: 400, italic: false };
                    c.text(e, r, &f, t.ink, Align::Center);
                    if click {
                        self.keep();
                        let q = (self.doc.base.w as f32 / 2.0, self.doc.base.h as f32 / 2.0);
                        let mut a = self.new_ann(Tool::Emoji, (q.0 - 36.0, q.1 - 36.0));
                        a.pts[1] = (q.0 + 36.0, q.1 + 36.0);
                        a.text = e.into();
                        self.add(a);
                    }
                }
            }
            Pop::Cursor => {
                for (i, k) in CURSORS.iter().enumerate() {
                    let r = RectF::new(p.x + 6.0 + (i % 7) as f32 * 44.0, p.y + 6.0 + (i / 7) as f32 * 44.0, 44.0, 44.0);
                    let Some(img) = crate::output::cursor_image(*k) else { continue };
                    let (hot, _, click) = ui.behave(id((i, "cursor")), r, true);
                    let h = ui.anim(id((i, "cursor")), hot as u32 as f32, 90.0);
                    c.rrect(r.inset(1.0), 6.0, alpha(mix(t.ink, t.surface, 0.45), 0.35 + h * 0.4));
                    let k = (30.0 / img.w.max(img.h) as f32).min(1.0);
                    let (iw, ih) = (img.w as f32 * k, img.h as f32 * k);
                    c.image(&img, RectF::new(r.cx() - iw / 2.0, r.cy() - ih / 2.0, iw, ih), 1.0);
                    if click {
                        self.insert_image(img, Tool::Cursor, None);
                    }
                }
            }
            Pop::Image => {
                for (i, (icon, label, hint)) in [("file_open", "From file", ""), ("content_paste", "From clipboard", "Ctrl+V"), ("screenshot_monitor", "From screen", "")].into_iter().enumerate() {
                    let r = RectF::new(p.x + 5.0, p.y + 5.0 + i as f32 * 30.0, p.w - 10.0, 29.0);
                    if ui.row(c, r, &t, Some(icon), &tr(label), hint, false, true) {
                        self.pop = Pop::None;
                        self.tool = Tool::Select;
                        match i {
                            0 => crate::editwin::ask_image(w.hwnd.0 as isize),
                            1 => self.paste(),
                            _ => crate::editwin::ask_screen(w.hwnd.0 as isize, |e, i| e.insert_image(i, Tool::Image, None)),
                        }
                    }
                }
            }
            Pop::More => self.more_popup(ui, c, p),
            Pop::Backdrop => self.backdrop_popup(ui, c, p, w),
            Pop::None => {}
        });
    }
    fn color_popup(&mut self, ui: &mut Ui, c: &Canvas, p: RectF, slot: u8) {
        let t = self.theme;
        let mut y = p.y + 10.0;
        let (x, w) = (p.x + 10.0, p.w - 20.0);
        let slots = self.slots();
        if slots.len() > 1 {
            let sw = w / slots.len() as f32;
            for (i, k) in slots.iter().enumerate() {
                let r = RectF::new(x + i as f32 * sw, y, sw, 28.0);
                if ui.button(c, r.inset(1.0), &t, &tr(["Outline", "Fill", "Text"][*k as usize]), *k == slot, true) {
                    self.pop = Pop::Color(*k);
                    self.hsv = rgb_hsv(self.color_slot(*k));
                }
            }
            y += 34.0;
        }
        let mut col = self.color_slot(slot);
        let mut a = col[3];
        if ui.color_field(c, RectF::new(x, y, w, 160.0), &mut self.hsv, &mut a, true) {
            if a == 0.0 && col[3] == 0.0 {
                // Picking a colour for an empty fill must show it.
                a = 1.0;
            }
            col = alpha(hsv_rgb(self.hsv), a);
            self.set_color(slot, col);
        }
        y += 170.0;
        let n = PALETTE.len() / 2;
        let sw = w / n as f32;
        for (i, v) in PALETTE.iter().enumerate() {
            let r = RectF::new(x + (i % n) as f32 * sw + (sw - 26.0) / 2.0, y + (i / n) as f32 * 28.0, 26.0, 26.0);
            if ui.swatch(c, r, &t, rgb(*v), hex(alpha(col, 1.0)) == hex(rgb(*v)) && col[3] > 0.0) {
                self.hsv = rgb_hsv(rgb(*v));
                self.set_color(slot, rgb(*v));
            }
        }
        y += 60.0;
        let mut h = hex(col);
        if ui.field(c, RectF::new(x, y, w - 96.0, 28.0), &t, id("hex"), &mut h, "#rrggbb") {
            if let Some(v) = parse_color(&h) {
                self.hsv = rgb_hsv(v);
                self.set_color(slot, v);
            }
        }
        if ui.button(c, RectF::new(p.r() - 98.0, y, 88.0, 28.0), &t, &tr("None"), col[3] == 0.0, slot == 1) {
            self.set_color(slot, [0.0; 4]);
        }
        if self.hdr.is_some() {
            let mut g = self.style().gain;
            if ui.slider(c, RectF::new(x, y + 32.0, w, 28.0), &t, &tr("HDR gain"), &mut g, 1.0, 8.0, 0.1) {
                self.restyle(true, |s| s.gain = g);
            }
        }
    }
    fn style_rows(&self) -> usize {
        let t = self.subject();
        let dash = t.stroke() && !matches!(t, Tool::Highlighter | Tool::Eraser);
        let radius = matches!(t, Tool::Rect | Tool::Balloon | Tool::Image | Tool::Clone | Tool::Magnify | Tool::Blur | Tool::Mosaic | Tool::Remove | Tool::Spotlight | Tool::Marker);
        let n = t.stroke() as usize
            + dash as usize
            + radius as usize
            + (t == Tool::Arrow) as usize
            + t.amount().is_some() as usize
            + matches!(t, Tool::Spotlight | Tool::Magnify) as usize
            + if t.texty() { 4 } else { 0 }
            + if t == Tool::Step { 3 } else { 0 }
            + 2;
        n + self.style().shadow as usize * 2
    }
    fn style_popup(&mut self, ui: &mut Ui, c: &Canvas, p: RectF) {
        let t = self.theme;
        let tool = self.subject();
        let s0 = self.style();
        let mut s = s0.clone();
        let (x, w) = (p.x + 12.0, p.w - 24.0);
        let mut y = p.y + 8.0;
        let mut row = || {
            let r = RectF::new(x, y, w, 30.0);
            y += 32.0;
            r
        };
        let segments = |ui: &mut Ui, c: &Canvas, r: RectF, label: &str, names: &[&str], cur: u8| -> u8 {
            ui.label(c, r, &t, &tr(label));
            let lw = 92.0;
            let sw = (r.w - lw) / names.len() as f32;
            let mut out = cur;
            for (i, n) in names.iter().enumerate() {
                let b = RectF::new(r.x + lw + i as f32 * sw, r.y + 1.0, sw, r.h - 2.0).inset(1.0);
                if ui.button(c, b, &t, n, cur == i as u8, true) {
                    out = i as u8;
                }
            }
            out
        };
        if tool.texty() {
            let r = row();
            ui.label(c, r, &t, &tr("Font"));
            if ui.button(c, RectF::new(r.x + 92.0, r.y, r.w - 92.0, r.h), &t, &s.font, self.font_list, true) {
                self.font_list = !self.font_list;
                if self.fonts.is_empty() {
                    self.fonts = crate::output::font_families();
                }
            }
            if self.font_list {
                let r = row();
                ui.field(c, r, &t, id("font filter"), &mut self.font_filter, &tr("Search"));
                let q = ui.field_text(id("font filter")).map(str::to_string).unwrap_or(self.font_filter.clone()).to_lowercase();
                let names: Vec<&String> = self.fonts.iter().filter(|f| f.to_lowercase().contains(&q)).collect();
                let box_ = RectF::new(x, r.b() + 4.0, w, 204.0);
                let off = ui.scroll_of(id("fonts"), box_, names.len() as f32 * 28.0);
                let mut chosen = None;
                c.clip(box_, || {
                    for (i, n) in names.iter().enumerate() {
                        let r = RectF::new(box_.x, box_.y + i as f32 * 28.0 - off, box_.w, 27.0);
                        if r.b() < box_.y || r.y > box_.b() {
                            continue;
                        }
                        if ui.row(c, r, &t, None, n, "", **n == s.font, box_.has(ui.mouse)) {
                            chosen = Some(n.to_string());
                        }
                    }
                });
                if let Some(f) = chosen {
                    s.font = f;
                    self.font_list = false;
                }
                for _ in 0..6 {
                    row();
                }
                row();
            }
            ui.slider(c, row(), &t, &tr("Font size"), &mut s.size, 6.0, 200.0, 1.0);
            let r = row();
            ui.label(c, r, &t, &tr("Format"));
            for (i, (n, on)) in [("format_bold", s.bold), ("format_italic", s.italic)].into_iter().enumerate() {
                if ui.icon(c, RectF::new(r.x + 92.0 + i as f32 * 34.0, r.y - 1.0, 32.0, 32.0), &t, n, 0.0, on, true, "") {
                    if i == 0 { s.bold = !s.bold } else { s.italic = !s.italic }
                }
            }
            for (i, n) in ["format_align_left", "format_align_center", "format_align_right"].into_iter().enumerate() {
                if ui.icon(c, RectF::new(r.x + 170.0 + i as f32 * 34.0, r.y - 1.0, 32.0, 32.0), &t, n, 0.0, s.align == i as u8, true, "") {
                    s.align = i as u8;
                }
            }
            row();
            y -= 32.0;
        }
        let mut row = || {
            let r = RectF::new(x, y, w, 30.0);
            y += 32.0;
            r
        };
        if tool == Tool::Step {
            ui.slider(c, row(), &t, &tr("Size"), &mut s.size, 12.0, 160.0, 1.0);
            s.steps = segments(ui, c, row(), "Numbering", &["1", "A", "a", "I", "i"], s.steps);
            let mut n = self.selected().map_or(1, |a| a.number) as f32;
            if ui.slider(c, row(), &t, &tr("Number"), &mut n, 1.0, 99.0, 1.0) {
                if let Some(a) = self.selected_mut() {
                    a.number = n as i32;
                }
            }
        }
        if tool.stroke() {
            ui.slider(c, row(), &t, &tr("Width"), &mut s.width, 0.0, 60.0, 1.0);
            if !matches!(tool, Tool::Highlighter | Tool::Eraser) {
                let r = row();
                ui.label(c, r, &t, &tr("Border"));
                let sw = (r.w - 92.0) / 5.0;
                for i in 0..5u8 {
                    let b = RectF::new(r.x + 92.0 + i as f32 * sw, r.y + 1.0, sw, 28.0).inset(1.0);
                    if ui.button(c, b, &t, "", s.dash == i, true) {
                        s.dash = i;
                    }
                    let g = c.geometry((b.x + 5.0, b.cy()), &[Seg::Line((b.r() - 5.0, b.cy()))], false);
                    c.stroke_geo(&g, 2.0, i, i != 2, t.ink);
                    // Distinct ids: buttons without text share their label.
                }
            }
        }
        if tool == Tool::Arrow {
            s.arrow = segments(ui, c, row(), "Arrow", &["▲", "◣", "◆", "△", "∧"], s.arrow);
        }
        if let Some((label, lo, hi, _)) = tool.amount() {
            ui.slider(c, row(), &t, &tr(label), &mut s.amount, lo, hi, if hi < 10.0 { 0.1 } else { 1.0 });
        }
        if matches!(tool, Tool::Spotlight | Tool::Magnify) {
            let mut e = s.ellipse;
            ui.toggle(c, row(), &t, &tr("Ellipse"), &mut e);
            s.ellipse = e;
        }
        if matches!(tool, Tool::Rect | Tool::Balloon | Tool::Image | Tool::Clone | Tool::Magnify | Tool::Blur | Tool::Mosaic | Tool::Remove | Tool::Spotlight | Tool::Marker) {
            ui.slider(c, row(), &t, &tr("Corner radius"), &mut s.radius, 0.0, 80.0, 1.0);
        }
        let mut o = s.opacity * 100.0;
        if ui.slider(c, row(), &t, &tr("Opacity"), &mut o, 5.0, 100.0, 1.0) {
            s.opacity = o / 100.0;
        }
        ui.toggle(c, row(), &t, &tr("Shadow"), &mut s.shadow);
        if s0.shadow {
            ui.slider(c, row(), &t, &tr("Shadow blur"), &mut s.shadow_blur, 0.0, 40.0, 1.0);
            let mut d = s.shadow_offset.1;
            if ui.slider(c, row(), &t, &tr("Shadow offset"), &mut d, 0.0, 40.0, 1.0) {
                s.shadow_offset = (d, d);
            }
        }
        if s != s0 {
            self.restyle(ui.held(), |x| *x = s.clone());
        }
    }
    fn more_popup(&mut self, ui: &mut Ui, c: &Canvas, p: RectF) {
        let t = self.theme;
        let has = self.sel.is_some();
        let any = !self.doc.anns.is_empty();
        let rows: Vec<(&'static str, &str, &str, bool)> = vec![
            ("push_pin", "Pin", "Ctrl+P", self.in_place),
            ("content_copy", "Copy image", "Ctrl+C", self.in_place),
            ("save", "Save as", "Ctrl+Shift+S", true),
            ("document_scanner", "Export PDF (OCR)", "", true),
            ("print", "Print", "Ctrl+Shift+P", true),
            ("file_open", "Open", "Ctrl+O", true),
            ("note_add", "New image", "Ctrl+N", true),
            ("fit_screen", "Fit", "Ctrl+0", true),
            ("flip_to_front", "Bring to front", "Home", has),
            ("flip_to_back", "Send to back", "End", has),
            ("grid_view", "Flatten", "Ctrl+Shift+F", !self.doc.plain()),
            ("delete", "Clear", "Shift+Del", any),
            ("restart_alt", "Reselect", "", self.in_place),
            if self.in_place { ("swap_vert", "Scrolling capture", "", self.can_scroll) } else { ("check", "Done", "Enter", true) },
            ("close", "Close", "Esc", true),
        ];
        let mut picked = None;
        let mut y = p.y + 5.0;
        if !self.in_place {
            // The tools that are not in the bar.
            for (i, (tool, icon, tip, key, _)) in GROUPS[7].iter().enumerate() {
                if ui.tool(c, RectF::new(p.x + 6.0 + i as f32 * 39.0, y, 39.0, 38.0), &t, icon, 0.0, self.tool == *tool, true, &format!("{} ({key})", tr(tip))) {
                    self.pick(*tool, 0);
                    self.popup_key += 1;
                }
            }
            let more = [
                ("document_scanner", format!("{} (Shift+T)", tr("Live text (O)").replace(" (O)", "")), self.live.is_some(), self.ocr != crate::config::OcrMode::Off),
                ("auto_fix_high", format!("{} (Shift+F)", tr("Effects")), self.fx.is_some(), true),
                ("wallpaper", tr("Backdrop"), self.doc.backdrop.on, true),
            ];
            for (i, (icon, tip, on, ready)) in more.into_iter().enumerate() {
                if ui.tool(c, RectF::new(p.x + 6.0 + (i + 4) as f32 * 39.0, y, 39.0, 38.0), &t, icon, 0.0, on, ready, &tip) {
                    match i {
                        0 => self.toggle_ocr(),
                        1 => self.toggle_fx(),
                        _ => self.open(Pop::Backdrop, self.pop_anchor),
                    }
                }
            }
            c.fill(RectF::new(p.x + 10.0, y + 41.0, p.w - 20.0, 1.0), t.border);
            y += 46.0;
        }
        for (i, (icon, label, hint, on)) in rows.iter().enumerate() {
            // An editor window has these in its bar, or cannot do them.
            if !self.in_place && matches!(i, 0 | 1 | 12) {
                continue;
            }
            if ui.row(c, RectF::new(p.x + 5.0, y, p.w - 10.0, 27.0), &t, Some(icon), &tr(label), hint, false, *on) {
                picked = Some(i);
            }
            y += 28.0;
        }
        y += 4.0;
        c.fill(RectF::new(p.x + 10.0, y, p.w - 20.0, 1.0), t.border);
        let mut turn = None;
        for (i, (n, tip)) in [("rotate_left", "Rotate left"), ("rotate_right", "Rotate right"), ("flip", "Flip horizontally"), ("flip", "Flip vertically")].into_iter().enumerate() {
            let r = RectF::new(p.x + 8.0 + i as f32 * 36.0, y + 6.0, 34.0, 34.0);
            if ui.icon(c, r, &t, n, if i == 3 { 90.0 } else { 0.0 }, false, true, &tr(tip)) {
                turn = Some(i);
            }
        }
        for (i, (n, dark)) in [("light_mode", false), ("dark_mode", true)].into_iter().enumerate() {
            let r = RectF::new(p.r() - 78.0 + i as f32 * 36.0, y + 6.0, 34.0, 34.0);
            if ui.icon(c, r, &t, n, 0.0, t.dark == dark, true, &tr(if dark { "Dark" } else { "Light" })) {
                self.prefs.dark = Some(dark);
                let next = if dark { crate::config::AppTheme::Dark } else { crate::config::AppTheme::Light };
                set_app_theme(next);
                if let Ok(mut cfg) = crate::config::Config::read() {
                    let before = cfg.clone();
                    cfg.theme = next;
                    let _ = cfg.store(&before);
                }
                self.theme = if self.in_place { Theme::new(dark, t.accent) } else { window_colors(dark) };
            }
        }
        let y = y + 48.0;
        ui.label(c, RectF::new(p.x + 12.0, y, 60.0, 28.0), &t, &tr("Size"));
        let old = self.resize_text.clone();
        for i in 0..2 {
            let r = RectF::new(p.x + 74.0 + i as f32 * 68.0, y, 60.0, 28.0);
            let key = id(("size", i));
            let mut v = self.resize_text[i].clone();
            if ui.field(c, r, &t, key, &mut v, "") {
                self.resize_text[i] = v;
                if !self.canvas_resize {
                    // Keep the shape of the picture.
                    let (w, h) = (self.doc.base.w as f32, self.doc.base.h as f32);
                    if let Ok(n) = self.resize_text[i].parse::<f32>() {
                        self.resize_text[1 - i] = format!("{:.0}", if i == 0 { n * h / w } else { n * w / h });
                    }
                }
            }
        }
        let changed = old == self.resize_text && self.resize_text != [self.doc.base.w.to_string(), self.doc.base.h.to_string()];
        if ui.button(c, RectF::new(p.r() - 76.0, y, 66.0, 28.0), &t, &tr("Resize"), changed, true) {
            if let (Ok(w), Ok(h)) = (self.resize_text[0].parse::<i32>(), self.resize_text[1].parse::<i32>()) {
                self.resize(w, h);
            }
        }
        ui.toggle(c, RectF::new(p.x + 12.0, y + 32.0, p.w - 24.0, 30.0), &t, &tr("Resize the canvas only"), &mut self.canvas_resize);

        if let Some(i) = turn {
            self.turn(i);
        }
        if let Some(i) = picked {
            self.pop = Pop::None;
            match i {
                0 => self.acts.push(Act::Pin),
                1 => self.acts.push(Act::Copy),
                2 => self.acts.push(Act::SaveAs),
                3 => self.acts.push(Act::ExportPdf),
                4 => self.acts.push(Act::Print),
                5 => self.acts.push(Act::Open),
                6 => self.acts.push(Act::New),
                7 => self.fit(true),
                8 => self.order(2),
                9 => self.order(-2),
                10 => self.flatten(),
                11 => self.clear(),
                13 if self.in_place => self.acts.push(Act::Scroll),
                13 => self.acts.push(Act::Confirm),
                14 => self.acts.push(Act::Cancel),
                _ => self.acts.push(Act::Reselect),
            }
        }
    }
    fn resize(&mut self, w: i32, h: i32) {
        if w < 1 || h < 1 || w > crate::img::MAX_SIDE || h > crate::img::MAX_SIDE || w as i64 * h as i64 > crate::img::MAX_PIXELS {
            return self.say(tr("This size is not supported"));
        }
        let (ow, oh) = (self.doc.base.w, self.doc.base.h);
        self.keep();
        if self.canvas_resize {
            let mut out = Image::blank(w, h);
            let (dx, dy) = ((w - ow) / 2, (h - oh) / 2);
            out.blit(&self.doc.base, dx, dy);
            self.doc.replace(out, |p| (p.0 + dx as f32, p.1 + dy as f32));
        } else {
            match self.doc.base.scaled(w, h) {
                Ok(i) => self.doc.replace(i, |p| (p.0 * w as f32 / ow as f32, p.1 * h as f32 / oh as f32)),
                Err(e) => return self.say(e.to_string()),
            }
        }
        self.pop = Pop::None;
        self.live = None;
        self.fit(true);
    }
    /// 0 left, 1 right, 2 mirror, 3 upside down.
    fn turn(&mut self, how: usize) {
        self.keep();
        let (w, h) = (self.doc.base.w as f32, self.doc.base.h as f32);
        let img = crate::fx::turn(&self.doc.base, how);
        self.doc.replace(img, |p| match how {
            0 => (p.1, w - p.0),
            1 => (h - p.1, p.0),
            2 => (w - p.0, p.1),
            _ => (p.0, h - p.1),
        });
        for a in self.doc.anns.iter_mut().filter(|a| a.tool.boxed()) {
            let r = RectF::from_points(a.pts[0], a.pts[1]);
            a.pts = vec![(r.x, r.y), (r.r(), r.b())];
        }
        self.live = None;
        if how < 2 {
            self.fit(true);
        }
    }
    fn backdrop_popup(&mut self, ui: &mut Ui, c: &Canvas, p: RectF, w: &Rc<Window>) {
        let t = self.theme;
        let old = self.doc.backdrop.clone();
        let mut b = old.clone();
        let (x, pw) = (p.x + 12.0, p.w - 24.0);
        ui.toggle(c, RectF::new(x, p.y + 8.0, pw, 30.0), &t, &tr("Backdrop"), &mut b.on);
        let mut y = p.y + 46.0;
        let sw = pw / 6.0;
        for (i, (a, z)) in GRADIENTS.iter().enumerate() {
            let r = RectF::new(x + (i % 6) as f32 * sw, y + (i / 6) as f32 * 34.0, sw, 32.0).inset(2.0);
            let (hot, _, click) = ui.behave(id((i, "grad")), r, true);
            let h = ui.anim(id((i, "grad")), hot as u32 as f32, 90.0);
            c.gradient_rrect(r.inset(1.0 - h), 5.0, (r.x, r.y), (r.r(), r.b()), &[(0.0, rgb(*a)), (1.0, rgb(*z))]);
            if b.from == rgb(*a) && b.to == rgb(*z) && !b.clear && b.picture.is_none() {
                c.frame(r.inset(-0.5), 6.0, 1.5, t.accent);
            }
            if click {
                b = Backdrop { on: true, from: rgb(*a), to: rgb(*z), clear: false, picture: None, ..b };
            }
        }
        y += 72.0;
        if ui.button(c, RectF::new(x, y, pw / 2.0 - 2.0, 28.0), &t, &tr("Transparent"), b.clear, true) {
            b = Backdrop { on: true, clear: true, picture: None, ..b };
        }
        if ui.button(c, RectF::new(x + pw / 2.0 + 2.0, y, pw / 2.0 - 2.0, 28.0), &t, &tr("Image file"), b.picture.is_some(), true) {
            crate::editwin::ask_backdrop(w.hwnd.0 as isize);
        }
        y += 34.0;
        for (label, v, hi) in [("Margin", &mut b.margin, 300.0), ("Padding", &mut b.padding, 200.0), ("Corner radius", &mut b.radius, 80.0), ("Shadow", &mut b.shadow, 100.0), ("Angle", &mut b.angle, 360.0)] {
            ui.slider(c, RectF::new(x, y, pw, 30.0), &t, &tr(label), v, 0.0, hi, 1.0);
            y += 32.0;
        }
        const RATIOS: [(&str, f32); 9] =
            [("Auto", 0.0), ("1:1", 1.0), ("4:3", 4.0 / 3.0), ("3:2", 1.5), ("16:9", 16.0 / 9.0), ("5:3", 5.0 / 3.0), ("9:16", 9.0 / 16.0), ("3:4", 0.75), ("2:3", 2.0 / 3.0)];
        let sw = pw / 5.0;
        for (i, (n, v)) in RATIOS.iter().enumerate() {
            let r = RectF::new(x + (i % 5) as f32 * sw, y + (i / 5) as f32 * 28.0, sw, 27.0).inset(1.0);
            if ui.button(c, r, &t, &tr(n), b.ratio == *v, true) {
                b.ratio = *v;
            }
        }
        if b != old {
            if self.before.is_none() {
                self.keep();
                self.before = Some(self.doc.clone());
            }
            let resized = b.frame(100.0, 100.0) != old.frame(100.0, 100.0);
            self.doc.backdrop = b.clone();
            self.prefs.backdrop = Backdrop { on: false, ..b };
            if resized && !self.in_place {
                self.fit(true);
            }
        }
    }
    pub fn drop_picture(&mut self, img: Image) {
        self.keep();
        self.doc.backdrop.on = true;
        self.doc.backdrop.picture = Some(Picture(Arc::new(img)));
    }
}
impl Drop for Editor {
    fn drop(&mut self) {
        self.prefs.save();
    }
}

pub fn readout() -> Font {
    Font { weight: 500, ..ui_font(12.5) }
}
/// Consistent app-wide theme for editor and video windows.
pub fn window_theme() -> Theme {
    window_colors(app_dark())
}
fn window_colors(dark: bool) -> Theme {
    let t = Theme::new(dark, system_accent());
    if dark { Theme { surface: rgb(0x161618), border: rgb(0x2c2c32), ..t } } else { t }
}
