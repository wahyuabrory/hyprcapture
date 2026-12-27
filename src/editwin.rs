//! The editor in its own window, and the pickers the editor asks for.
use crate::ann::Tool;
use crate::capture::{cursor_pos, monitors};
use crate::config::*;
use crate::editor::{Act, Editor, TOP, window_theme};
use crate::gfx::*;
use crate::i18n::tr;
use crate::img::{Image, Rect};
use crate::output::{self, Deliver};
use crate::ui::*;
use crate::win::*;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::Shell::DragAcceptFiles;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING};

struct EditWin {
    ed: Editor,
    ui: Ui,
    cfg: Config,
    path: Option<PathBuf>,
    /// No change since the last save.
    saved: bool,
    fitted: bool,
}
fn hwnd(h: isize) -> HWND {
    HWND(h as *mut _)
}
fn load(h: isize, then: impl FnOnce(&mut Editor, Image) + 'static) {
    defer(move || {
        let Some(p) = output::ask_open(hwnd(h)) else { return };
        match Image::load(&p) {
            Ok(i) => with_editor(h, |e| then(e, i)),
            Err(e) => with_editor(h, |ed| ed.say(format!("{e:#}"))),
        }
    });
}
pub fn ask_image(h: isize) {
    load(h, |e, i| e.insert_image(i, Tool::Image, None));
}
pub fn ask_backdrop(h: isize) {
    load(h, |e, i| e.drop_picture(i));
}
pub fn ask_effect_file(h: isize, param: usize) {
    defer(move || {
        if let Some(p) = output::ask_open(hwnd(h)) {
            with_editor(h, |e| {
                if let Some(f) = &mut e.fx {
                    f.set_file(param, p.to_string_lossy().into());
                }
            });
        }
    });
}
/// Hide the editor, let the user select a part of the screen, and insert it.
pub fn ask_screen(h: isize, then: fn(&mut Editor, Image)) {
    defer(move || unsafe {
        let _ = ShowWindow(hwnd(h), SW_HIDE);
        let _ = DwmFlush();
        crate::overlay::pick(Box::new(move |img| {
            let _ = ShowWindow(hwnd(h), SW_SHOW);
            let _ = SetForegroundWindow(hwnd(h));
            if let Some(i) = img {
                with_editor(h, |e| then(e, i));
            }
        }));
    });
}

pub fn open(img: Image, path: Option<PathBuf>) {
    let cfg = Config::load().unwrap_or_default();
    let mons = monitors();
    let c = cursor_pos();
    let Some(m) = mons.iter().find(|m| m.rect.has(c.0, c.1)).or(mons.first()) else { return };
    let s = m.scale;
    // The picture fills the window under the bar.
    let (iw, ih, top) = (img.w as f32, img.h as f32, TOP * s);
    let (mw, mh) = (m.work.w as f32 * 0.86, m.work.h as f32 * 0.88);
    let k = (mw / iw).min((mh - top) / ih).min(1.0);
    let (w, h) = ((iw * k).max(960.0 * s).min(mw).round() as i32, ((ih * k).max(420.0 * s) + top).min(mh).round() as i32);
    let r = Rect::new(m.work.x + (m.work.w - w) / 2, m.work.y + (m.work.h - h) / 2, w, h);
    let mut ed = Editor::new(img, &cfg);
    ed.hdr = m.hdr;
    ed.theme = window_theme();
    let dark = ed.theme.dark;
    let v = Rc::new(RefCell::new(EditWin { ed, ui: Ui::default(), cfg, path, saved: false, fitted: false }));
    match Window::open(Options { title: "HyprCapture", rect: r, style: WS_OVERLAPPEDWINDOW, ex: WINDOW_EX_STYLE(0), hdr: m.hdr }, v.clone()) {
        Ok(w) => unsafe {
            let on = BOOL(dark as i32);
            let _ = DwmSetWindowAttribute(w.hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&on as *const BOOL).cast(), 4);
            w.frameless((640.0, 480.0));
            w.free_scroll();
            DragAcceptFiles(w.hwnd, true);
            // Allow file drops from File Explorer (Medium IL) when running with UIAccess or elevated.
            for msg in [WM_DROPFILES, WM_COPYDATA, 0x0049] {
                let _ = ChangeWindowMessageFilterEx(w.hwnd, msg, MSGFLT_ALLOW, None);
            }
            register(&w, &v);
            v.borrow().title(&w);
            w.show(true);
        },
        Err(e) => crate::log(&format!("editor: {e:#}")),
    }
}
/// Open a picture file in the editor.
pub fn open_file(p: PathBuf) {
    if crate::vidwin::is_video(&p) {
        return crate::vidwin::open(p);
    }
    open_picture(p);
}
pub fn open_picture(p: PathBuf) {
    match Image::load(&p) {
        Ok(i) => open(i, Some(p)),
        Err(e) => output::toast(&tr("Cannot open the image"), &format!("{e:#}"), None),
    }
}
pub fn open_dialog() {
    if let Some(p) = output::ask_open(host()) {
        open_file(p);
    }
}
/// Edit the clipboard picture, or start with a white canvas.
pub fn open_clipboard() {
    open(crate::clip::image().unwrap_or_else(blank), None);
}
fn blank() -> Image {
    Image::filled(1280, 720, [255; 4])
}

impl EditWin {
    fn title(&self, w: &Window) {
        let n = self.path.as_ref().map_or(tr("Untitled"), |p| p.file_name().unwrap_or_default().to_string_lossy().into());
        unsafe {
            let _ = SetWindowTextW(w.hwnd, &HSTRING::from(format!("{n} · HyprCapture")));
        }
    }
    fn deliver(&mut self, save: bool, copy: bool) {
        self.ed.finish_text();
        let mode = Mode::Region;
        let hdr = self.ed.hdr.filter(|_| self.cfg.screenshot_mode == Dynamic::Hdr);
        output::deliver(
            vec![self.ed.doc.clone()],
            Deliver { save, copy, thumb: true, path: None, mode, meta: Meta::default(), at: cursor_pos(), hdr, reply: None },
            self.cfg.clone(),
        );
        self.saved = true;
    }
    fn act(&mut self, a: Act, w: &Rc<Window>) {
        let h = w.hwnd.0 as isize;
        self.ed.finish_text();
        match a {
            Act::Confirm => {
                self.deliver(self.cfg.save, self.cfg.clipboard);
                w.close();
            }
            Act::Cancel => self.leave(w),
            Act::Save => match self.path.clone() {
                // Only an opened file is written in place.
                Some(p) => match self.ed.doc.render(self.ed.hdr) {
                    Ok(img) if p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) => {
                        self.ed.say(tr("Saving PDF..."));
                        let ui = Remote::new();
                        let hdr = self.ed.hdr;
                        crate::gfx::work(move || {
                            let r = output::write(&img, &p, hdr);
                            ui.run(move || {
                                with_view(h, |v, _| match r {
                                    Ok(()) => {
                                        v.saved = true;
                                        v.ed.say(tr("Saved"));
                                    }
                                    Err(e) => v.ed.say(format!("{e:#}")),
                                });
                            });
                        });
                    }
                    Ok(img) => match output::write(&img, &p, self.ed.hdr) {
                        Ok(()) => {
                            self.saved = true;
                            self.ed.say(tr("Saved"));
                        }
                        Err(e) => self.ed.say(format!("{e:#}")),
                    },
                    Err(e) => self.ed.say(format!("{e:#}")),
                },
                None => self.save_as(h, false),
            },
            Act::SaveAs => self.save_as(h, false),
            Act::ExportPdf => self.save_as(h, true),
            Act::Copy => match self.ed.doc.render(None).and_then(|i| crate::clip::set_image(&i, None)) {
                Ok(()) => self.ed.say(tr("Copied")),
                Err(e) => self.ed.say(format!("{e:#}")),
            },
            Act::Pin => match self.ed.doc.render(self.ed.hdr) {
                Ok(i) => defer(move || crate::pin::open(i, None)),
                Err(e) => self.ed.say(format!("{e:#}")),
            },
            Act::Print => {
                if let Err(e) = self.ed.doc.render(None).and_then(|i| output::print(&i)) {
                    self.ed.say(format!("{e:#}"));
                }
            }
            Act::Open => defer(open_dialog),
            Act::New => defer(|| open(blank(), None)),
            Act::Reselect => {
                w.close();
                defer(|| crate::overlay::open(crate::overlay::Request { edit: true, ..Default::default() }));
            }
            Act::Add => ask_screen(h, |e, i| e.add_capture(i)),
            Act::Scroll => {}
        }
        w.redraw();
    }
    fn save_as(&mut self, h: isize, pdf_only: bool) {
        let img = match self.ed.doc.render(self.ed.hdr) {
            Ok(i) => i,
            Err(e) => return self.ed.say(format!("{e:#}")),
        };
        let name = match &self.path {
            Some(p) => p.file_stem().unwrap_or_default().to_string_lossy().into(),
            None => output::file_name(&self.cfg, &Meta::default()),
        };
        let hdr = self.ed.hdr;
        defer(move || {
            let pick = if pdf_only { output::ask_save_pdf(hwnd(h), &name) } else { output::ask_save(hwnd(h), &name, img.hdr.is_some()) };
            let Some(pick) = pick else { return };
            if pick.is_pdf() {
                with_view(h, |v, _| v.ed.say(tr(if pick.pdf_ocr { "Saving searchable PDF..." } else { "Saving PDF..." })));
                let ui = Remote::new();
                crate::gfx::work(move || {
                    let r = output::write_pdf(&img, &pick.path, pick.pdf_ocr);
                    ui.run(move || {
                        with_view(h, |v, w| match r {
                            Ok(()) => {
                                v.path = Some(pick.path);
                                v.saved = true;
                                v.title(w);
                                v.ed.say(tr("Saved"));
                            }
                            Err(e) => v.ed.say(format!("{e:#}")),
                        });
                    });
                });
                return;
            }
            let r = output::write(&img, &pick.path, hdr);
            with_view(h, |v, w| match r {
                Ok(()) => {
                    v.path = Some(pick.path);
                    v.saved = true;
                    v.title(w);
                    v.ed.say(tr("Saved"));
                }
                Err(e) => v.ed.say(format!("{e:#}")),
            });
        });
    }
    fn leave(&mut self, w: &Rc<Window>) {
        if self.saved || !self.ed.edited() {
            return w.close();
        }
        let w = w.clone();
        defer(move || unsafe {
            let r = MessageBoxW(Some(w.hwnd), &HSTRING::from(tr("Close without saving the changes?")), &HSTRING::from("HyprCapture"), MB_OKCANCEL | MB_ICONWARNING);
            if r == IDOK {
                w.close();
            }
        });
    }
}
thread_local!(static OPEN: RefCell<Vec<(isize, std::rc::Weak<RefCell<EditWin>>, std::rc::Weak<Window>)>> = const { RefCell::new(vec![]) });
fn with_view(h: isize, f: impl FnOnce(&mut EditWin, &Rc<Window>)) {
    let v = OPEN.with_borrow(|o| o.iter().find(|e| e.0 == h).and_then(|e| Some((e.1.upgrade()?, e.2.upgrade()?))));
    if let Some((v, w)) = v {
        f(&mut v.borrow_mut(), &w);
        w.redraw();
    }
}
fn register(w: &Rc<Window>, v: &Rc<RefCell<EditWin>>) {
    OPEN.with_borrow_mut(|o| {
        o.retain(|e| e.1.strong_count() > 0);
        o.push((w.hwnd.0 as isize, Rc::downgrade(v), Rc::downgrade(w)));
    });
}
impl View for EditWin {
    fn paint(&mut self, c: &Canvas, w: &Rc<Window>) -> bool {
        let (ww, wh) = w.size.get();
        let s = w.scale();
        let t = self.ed.theme;
        let all = RectF::new(0.0, 0.0, ww as f32, wh as f32);
        self.ed.area = RectF::new(0.0, TOP * s, all.w, all.h - TOP * s);
        if !std::mem::replace(&mut self.fitted, true) {
            self.ed.fit(false);
        }
        c.fill(all, if t.dark { rgb(0x161618) } else { rgb(0xf7f7f8) });
        let mut a = self.ed.paint_canvas(c, s);
        let mut ui = std::mem::take(&mut self.ui);
        a |= ui.frame(c, s, |ui, c| self.ed.paint_ui(ui, c, w));
        self.ui = ui;
        for x in std::mem::take(&mut self.ed.acts) {
            self.act(x, w);
        }
        a
    }
    fn event(&mut self, ev: Ev, w: &Rc<Window>) {
        let s = w.scale();
        match &ev {
            Ev::Close => return self.leave(w),
            Ev::Resize => {
                self.fitted = false;
                return;
            }
            Ev::Drop(files) => {
                for f in files {
                    match Image::load(f) {
                        Ok(i) => self.ed.insert_image(i, Tool::Image, None),
                        Err(e) => self.ed.say(format!("{e:#}")),
                    }
                }
            }
            _ => {
                let used = self.ui.event(&ev, s);
                if !used || matches!(ev, Ev::Up(_)) {
                    if self.ed.edited() && matches!(ev, Ev::Down(_) | Ev::Key(_)) {
                        self.saved = false;
                    }
                    self.ed.event(&ev, s);
                }
            }
        }
        for x in std::mem::take(&mut self.ed.acts) {
            self.act(x, w);
        }
        w.redraw();
    }
    fn cursor(&self) -> windows::core::PCWSTR {
        if self.ui.over() { self.ui.cursor() } else { self.ed.cursor() }
    }
    fn moves_window(&self, p: P, s: f32) -> bool {
        p.1 < TOP * s && !self.ed.controls.iter().any(|r| r.has((p.0 / s, p.1 / s)))
    }
    fn editor(&mut self) -> Option<&mut Editor> {
        Some(&mut self.ed)
    }
}
