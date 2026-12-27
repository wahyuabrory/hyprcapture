//! The settings window. Every change is written to config.toml at once.
use crate::capture::{cursor_pos, monitors};
use crate::config::*;
use crate::gfx::*;
use crate::i18n::{self, tr};
use crate::img::Rect;
use crate::output;
use crate::ui::*;
use crate::win::*;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

const SIDE: f32 = 176.0;
const PAD: f32 = 28.0;
const FIELD: f32 = 230.0;
const TABS: [(&str, &str); 6] = [
    ("select_all", "Capture"),
    ("save", "Save"),
    ("radio_button_checked", "Record"),
    ("north_east", "Upload"),
    ("keyboard", "Shortcuts"),
    ("tune", "App"),
];
const SECONDS: [u32; 5] = [3, 5, 10, 20, 60];
const COUNTDOWN: [u32; 4] = [0, 3, 5, 10];
const LIMITS: [u32; 7] = [0, 5, 10, 30, 60, 300, 600];
const TYPES: [&str; 5] = ["png", "jpg", "bmp", "tif", "pdf"];

enum Kind {
    /// The two pictures: with space, app only.
    Look,
    Toggle(fn(&mut Config) -> &mut bool),
    Choice(Vec<String>, usize, fn(&mut Settings, usize)),
    Text(fn(&mut Config) -> &mut String),
    Folder(fn(&mut Config) -> &mut String),
    /// File name without its extension.
    Name,
    Keys(fn(&mut Hotkeys) -> &mut String),
    Start,
    Explorer,
    Button(&'static str, fn()),
}
struct Row {
    title: &'static str,
    help: String,
    kind: Kind,
}
pub struct Settings {
    cfg: Config,
    ui: Ui,
    theme: Theme,
    tab: usize,
    error: String,
    start: bool,
    explorer: bool,
    devices: (Vec<(String, String)>, Vec<(String, String)>),
    cameras: Vec<String>,
    /// The shortcut row that waits for keys.
    listening: Option<usize>,
    hwnd: isize,
}
type Open = (Weak<Window>, Weak<RefCell<Settings>>);
thread_local!(static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) });
fn with_view(f: impl FnOnce(&mut Settings)) {
    if let Some((w, v)) = OPEN.with_borrow(|o| o.as_ref().and_then(|o| Some((o.0.upgrade()?, o.1.upgrade()?)))) {
        f(&mut v.borrow_mut());
        w.redraw();
    }
}

pub fn open() {
    if let Some(w) = OPEN.with_borrow(|o| o.as_ref().and_then(|o| o.0.upgrade())) {
        unsafe {
            let _ = ShowWindow(w.hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(w.hwnd);
        }
        return;
    }
    let mons = monitors();
    let c = cursor_pos();
    let Some(m) = mons.iter().find(|m| m.rect.has(c.0, c.1)).or(mons.first()) else { return };
    let (w, h) = (((820.0 * m.scale) as i32).min(m.work.w), ((640.0 * m.scale) as i32).min(m.work.h));
    let r = Rect::new(m.work.x + (m.work.w - w) / 2, m.work.y + (m.work.h - h) / 2, w, h);
    let v = Rc::new(RefCell::new(Settings::new()));
    let title = format!("{} · HyprCapture", tr("Settings"));
    match Window::open(Options { title: &title, rect: r, style: WS_OVERLAPPEDWINDOW & !WS_MAXIMIZEBOX, ex: WINDOW_EX_STYLE(0), hdr: m.hdr }, v.clone()) {
        Ok(w) => unsafe {
            let dark = v.borrow().theme.dark;
            let on = BOOL(dark as i32);
            let _ = DwmSetWindowAttribute(w.hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&on as *const BOOL).cast(), 4);
            let c = COLORREF(if dark { 0x100f0f } else { 0xf5f4f4 });
            let _ = DwmSetWindowAttribute(w.hwnd, DWMWA_CAPTION_COLOR, (&c as *const COLORREF).cast(), 4);
            v.borrow_mut().hwnd = w.hwnd.0 as isize;
            OPEN.set(Some((Rc::downgrade(&w), Rc::downgrade(&v))));
            w.show(true);
        },
        Err(e) => crate::log(&format!("settings: {e:#}")),
    }
}

impl Settings {
    pub fn new() -> Self {
        let (cfg, error) = match Config::read() {
            Ok(c) => (c, String::new()),
            Err(e) => (Config::default(), format!("{e:#}")),
        };
        let cameras = crate::record::ffmpeg(&cfg).map(|e| crate::camera::devices(&e)).unwrap_or_default();
        Self { cfg, ui: Ui::default(), theme: Theme::system(), tab: 0, error, start: crate::starts_with_windows(), explorer: crate::explorer::active(), devices: crate::audio::devices(), cameras, listening: None, hwnd: 0 }
    }
    fn rows(&self) -> Vec<Row> {
        let c = &self.cfg;
        let row = |title, help: &str, kind| Row { title, help: if help.is_empty() { String::new() } else { tr(help) }, kind };
        let words = |v: &[&str]| v.iter().map(|s| tr(s)).collect::<Vec<_>>();
        let time = |v: &[u32], zero: &str| v.iter().map(|s| if *s == 0 { tr(zero) } else if *s < 60 { format!("{s} s") } else { format!("{} min", s / 60) }).collect::<Vec<_>>();
        // A value that is not in the list, from the file, shows the nearest entry.
        let near = |v: &[u32], x: u32| (0..v.len()).min_by_key(|i| v[*i].abs_diff(x)).unwrap_or(0);
        let device = |list: &[(String, String)], cur: &str, auto: bool| {
            let mut v = if auto { vec![tr("Auto")] } else { vec![] };
            v.push(tr("System default"));
            let n = v.len();
            v.extend(list.iter().map(|d| d.1.clone()));
            let i = if auto && cur == "auto" { 0 } else { list.iter().position(|d| d.0 == cur).map_or(n - 1, |i| i + n) };
            (v, i)
        };
        match self.tab {
            0 => {
                let mut v = vec![row("Window capture", "", Kind::Look)];
                if !c.window_only {
                    v.push(row("Background", "", Kind::Choice(words(&["Follow system", "White", "Black", "Real background", "Transparent"]), c.window_background.index(), |s, i| s.cfg.window_background = WindowBg::ALL[i])));
                }
                v.extend([
                    row("Include the cursor", "", Kind::Toggle(|c| &mut c.include_cursor)),
                    row("Detect windows", "Click a window to capture it", Kind::Toggle(|c| &mut c.fusion_mode)),
                    row("Confirm before capture", "Adjust the area first, then press Enter", Kind::Toggle(|c| &mut c.confirm_before_capture)),
                    row("Crosshair", "A cross and dashed lines before you select an area", Kind::Toggle(|c| &mut c.selection_guides)),
                    row("Auto scroll", "Scroll automatically during scrolling capture", Kind::Toggle(|c| &mut c.scroll_auto)),
                    row("Full screen takes", "", Kind::Choice(words(&["All monitors", "Current monitor", "Per monitor"]), c.fullscreen_scope.index(), |s, i| s.cfg.fullscreen_scope = FullScope::ALL[i])),
                ]);
                v
            }
            1 => {
                let ext = std::path::Path::new(&c.filename_template).extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase());
                let i = TYPES.iter().position(|t| ext.starts_with(t) || *t == "jpg" && ext == "jpeg").unwrap_or(0);
                let mut v = vec![
                    row("Save to a file", "", Kind::Toggle(|c| &mut c.save)),
                    Row { title: "Folder", help: expand(&c.save_dir).display().to_string(), kind: Kind::Folder(|c| &mut c.save_dir) },
                    row("File name", "%Y-%m-%d is the date, %H%M%S is the time", Kind::Name),
                    row("Format", "", Kind::Choice(["PNG", "JPEG", "BMP", "TIFF", "PDF (OCR)"].map(String::from).to_vec(), i, |s, i| {
                        let p = std::path::Path::new(&s.cfg.filename_template).with_extension(TYPES[i]);
                        s.cfg.filename_template = p.to_string_lossy().into();
                    })),
                    row("Copy to the clipboard", "", Kind::Toggle(|c| &mut c.clipboard)),
                    row("Show a notification", "", Kind::Toggle(|c| &mut c.screenshot_notification)),
                    row("Show a thumbnail", "", Kind::Toggle(|c| &mut c.show_thumbnail)),
                ];
                if c.show_thumbnail {
                    v.extend([
                        row("Thumbnail position", "", Kind::Choice(words(&["Top left", "Top right", "Bottom left", "Bottom right"]), c.thumbnail_position.index(), |s, i| s.cfg.thumbnail_position = Corner::ALL[i])),
                        row("Thumbnail time", "", Kind::Choice(time(&SECONDS, ""), near(&SECONDS, c.thumbnail_timeout_ms / 1000), |s, i| s.cfg.thumbnail_timeout_ms = SECONDS[i] * 1000)),
                    ]);
                }
                v
            }
            2 => {
                let fps = c.fps_options();
                let mut v = vec![
                    Row { title: "Folder", help: expand(&c.record_save_dir).display().to_string(), kind: Kind::Folder(|c| &mut c.record_save_dir) },
                    row("Format", "", Kind::Choice(["MP4", "MOV", "WebM", "MKV", "GIF", "APNG", "WebP"].map(String::from).to_vec(), c.record_format.index(), |s, i| s.cfg.record_format = Format::ALL[i])),
                    row("Codec", "", Kind::Choice(["Auto", "H.264", "H.265", "AV1", "VP9", "FFV1"].iter().map(|s| tr(s)).collect(), c.record_codec.index(), |s, i| s.cfg.record_codec = Codec::ALL[i])),
                    row("Frames per second", "", Kind::Choice(fps.iter().map(|f| f.to_string()).collect(), fps.iter().position(|f| *f == c.record_fps).unwrap_or(0), |s, i| s.cfg.record_fps = s.cfg.fps_options()[i])),
                    row("Countdown", "", Kind::Choice(time(&COUNTDOWN, "Off"), near(&COUNTDOWN, c.record_countdown_seconds), |s, i| s.cfg.record_countdown_seconds = COUNTDOWN[i])),
                    row("Time limit", "", Kind::Choice(time(&LIMITS, "Off"), near(&LIMITS, c.record_max_seconds), |s, i| s.cfg.record_max_seconds = LIMITS[i])),
                    row("Sound", "", Kind::Choice(words(&["Off", "System", "Microphone", "Mix"]), c.record_audio.index(), |s, i| s.cfg.record_audio = Sound::ALL[i])),
                ];
                if matches!(c.record_audio, Sound::System | Sound::Mix) {
                    let (l, i) = device(&self.devices.0, &c.record_audio_output, true);
                    v.push(row("Sound output", "", Kind::Choice(l, i, |s, i| s.cfg.record_audio_output = match i { 0 => "auto".into(), 1 => "default".into(), i => s.devices.0[i - 2].0.clone() })));
                }
                if matches!(c.record_audio, Sound::Microphone | Sound::Mix) {
                    let (l, i) = device(&self.devices.1, &c.record_audio_input, false);
                    v.push(row("Microphone", "", Kind::Choice(l, i, |s, i| s.cfg.record_audio_input = match i { 0 => "default".into(), i => s.devices.1[i - 1].0.clone() })));
                }
                if c.record_audio == Sound::Mix {
                    v.push(row("Mix", "", Kind::Choice(words(&["Manual", "Auto balance", "Voice priority"]), c.record_audio_mix.index(), |s, i| s.cfg.record_audio_mix = MixPreset::ALL[i])));
                }
                let mut cams = vec![tr("Off")];
                cams.extend(self.cameras.iter().cloned());
                let cam_i = if c.record_camera == "off" || c.record_camera.is_empty() { 0 } else { self.cameras.iter().position(|n| *n == c.record_camera).map_or(0, |i| i + 1) };
                v.push(row("Camera bubble", "Live face or phone camera saved as an editable track", Kind::Choice(cams, cam_i, |s, i| {
                    s.cfg.record_camera = if i == 0 { "off".into() } else { s.cameras[i - 1].clone() };
                })));
                if c.record_camera != "off" && !c.record_camera.is_empty() {
                    v.push(row("Camera shape", "", Kind::Choice(words(&["Circle", "Rounded", "Phone frame"]), c.record_camera_shape.index(), |s, i| s.cfg.record_camera_shape = CameraShape::ALL[i])));
                    v.push(row("Mirror camera", "", Kind::Toggle(|c| &mut c.record_camera_mirror)));
                }
                v.push(row("Track mouse clicks", "Enables 1-click Auto-zoom in the video editor", Kind::Toggle(|c| &mut c.record_track_clicks)));
                v
            }
            3 => {
                let signed = crate::upload::google_signed_in();
                vec![
                    row("Google OAuth JSON", "Import client_secret.json from Google Cloud Console", Kind::Button("Import", import_google_json)),
                    row("Google Client ID", "", Kind::Text(|c| &mut c.upload_google_client_id)),
                    row("Google Client Secret", "", Kind::Text(|c| &mut c.upload_google_client_secret)),
                    row(
                        "Google account",
                        if signed { "Signed in for Google Drive and YouTube" } else { "Sign in for 1-click Drive and YouTube uploads" },
                        if signed { Kind::Button("Sign out", google_sign_out) } else { Kind::Button("Sign in", google_sign_in) },
                    ),
                    row("Share Drive link publicly", "Anyone with the link can view", Kind::Toggle(|c| &mut c.upload_drive_public)),
                    row("YouTube privacy", "", Kind::Choice(words(&["Unlisted", "Private", "Public"]), c.upload_youtube_privacy.index(), |s, i| s.cfg.upload_youtube_privacy = YoutubePrivacy::ALL[i])),
                    row("S3 / R2 Endpoint", "AWS S3, Cloudflare R2, Backblaze B2, MinIO, Spaces", Kind::Text(|c| &mut c.upload_s3_endpoint)),
                    row("S3 / R2 Bucket", "", Kind::Text(|c| &mut c.upload_s3_bucket)),
                    row("S3 / R2 Region", "For example us-east-1 or auto for Cloudflare R2", Kind::Text(|c| &mut c.upload_s3_region)),
                    row("S3 / R2 Access Key", "", Kind::Text(|c| &mut c.upload_s3_access_key)),
                    row("S3 / R2 Secret Key", "", Kind::Text(|c| &mut c.upload_s3_secret_key)),
                    row("S3 / R2 Public URL", "Optional custom CDN URL prefix for copied links", Kind::Text(|c| &mut c.upload_s3_public_url)),
                    row("Custom upload command", "Use {file} for the exported path; printed URL is copied", Kind::Text(|c| &mut c.upload_custom_command)),
                    row("Caption API URL", "Optional OpenAI/Groq Whisper URL (blank = local Whisper or Windows Speech)", Kind::Text(|c| &mut c.caption_api_url)),
                    row("Caption API Key", "API key for Whisper auto-caption (optional)", Kind::Text(|c| &mut c.caption_api_key)),
                    row("Caption model", "For example whisper-1 or whisper-large-v3-turbo", Kind::Text(|c| &mut c.caption_model)),
                ]
            }
            4 => vec![
                row("Capture and edit", "", Kind::Keys(|h| &mut h.editor)),
                row("Capture without the editor", "", Kind::Keys(|h| &mut h.open)),
                row("Fullscreen", "", Kind::Keys(|h| &mut h.fullscreen)),
                row("Window", "", Kind::Keys(|h| &mut h.window)),
                row("Scrolling capture", "", Kind::Keys(|h| &mut h.scroll)),
                row("Record", "", Kind::Keys(|h| &mut h.record)),
                row("Record GIF", "", Kind::Keys(|h| &mut h.record_gif)),
                row("Copy text from screen", "", Kind::Keys(|h| &mut h.ocr)),
                row("Edit the clipboard", "", Kind::Keys(|h| &mut h.edit_clipboard)),
            ],
            _ => {
                let names = ["English", "简体中文", "繁體中文", "日本語", "Deutsch", "Français", "Español", "한국어"];
                let lang: Vec<String> = std::iter::once(tr("Follow system")).chain(names.map(String::from)).collect();
                let i = i18n::LANGS.iter().position(|l| *l == c.language).map_or(0, |i| i + 1);
                let mut v = vec![
                    row("Language", "", Kind::Choice(lang, i, |s, i| s.cfg.language = if i == 0 { "auto".into() } else { i18n::LANGS[i - 1].into() })),
                    row("Start with Windows", "", Kind::Start),
                    row("Show in File Explorer", "Right-click an image or a video to edit it here", Kind::Explorer),
                    row("Remember the toolbar choices", "", Kind::Toggle(|c| &mut c.remember_settings)),
                    row("Text recognition", "", Kind::Choice(vec!["Windows".into(), "Tesseract".into(), "PaddleOCR".into(), tr("Own command")], c.ocr_engine.index(), |s, i| s.cfg.ocr_engine = OcrEngine::ALL[i])),
                ];
                if c.ocr_engine == OcrEngine::Command {
                    v.push(row("Command", "", Kind::Text(|c| &mut c.ocr_command)));
                }
                v.extend([
                    row("Settings file", "", Kind::Button("Open", || output::open_path(&path()))),
                    row("Script file", "", Kind::Button("Open", || output::open_path(&crate::script::ensure()))),
                ]);
                v
            }
        }
    }
    /// Draw the page and store what changed.
    pub fn draw(&mut self, c: &Canvas, size: P, s: f32) -> bool {
        let before = self.cfg.clone();
        let t = self.theme;
        let (ww, wh) = (size.0 / s, size.1 / s);
        let mut ui = std::mem::take(&mut self.ui);
        let again = ui.frame(c, s, |ui, c| {
            // The panel edge is outside the window; it makes the full window take the mouse.
            ui.panel(c, RectF::new(-9.0, -9.0, ww + 18.0, wh + 18.0), &t);
            c.fill(RectF::new(0.0, 0.0, ww, wh), if t.dark { rgb(0x0f0f10) } else { rgb(0xf4f4f5) });
            let body = RectF::new(SIDE, 0.0, ww - SIDE, wh);
            c.fill(body, t.surface);
            c.fill(RectF::new(SIDE, 0.0, 1.0, wh), t.border);
            for (i, (icon, name)) in TABS.iter().enumerate() {
                if ui.row(c, RectF::new(12.0, 16.0 + i as f32 * 36.0, SIDE - 24.0, 32.0), &t, Some(icon), &tr(name), "", self.tab == i, true) {
                    self.tab = i;
                    self.listening = None;
                    ui.popup = 0;
                    stop();
                }
            }
            c.clip(body, || self.page(ui, c, body));
        });
        self.ui = ui;
        self.store(&before);
        again
    }
    fn page(&mut self, ui: &mut Ui, c: &Canvas, body: RectF) {
        let t = self.theme;
        let w = (body.w - 2.0 * PAD).min(640.0);
        let rows = self.rows();
        let high = |r: &Row| match r.kind {
            Kind::Look => 188.0,
            _ if self.help(r).is_empty() => 48.0,
            _ => 60.0,
        };
        let top = 76.0 + if self.error.is_empty() { 0.0 } else { 36.0 };
        let full = top + rows.iter().map(high).sum::<f32>() + 20.0;
        let y0 = body.y - ui.scroll_of(id(("settings", self.tab)), body, full);
        let x = body.x + PAD;
        c.text(&tr(TABS[self.tab].1), RectF::new(x, y0 + 24.0, w, 32.0), &Font { size: 22.0, ..ui_font(22.0) }, t.ink, Align::Left);
        if !self.error.is_empty() {
            c.text(&self.error, RectF::new(x, y0 + 68.0, w, 32.0), &ui_font(13.0), warn(&t), Align::Left);
        }
        let mut y = y0 + top;
        let spots: Vec<RectF> = rows.iter().map(|r| { let q = RectF::new(x, y, w, high(r)); y += q.h; q }).collect();
        // The row with the open list goes last, so that its list covers the others.
        let open = |ui: &Ui, i: usize| ui.popup != 0 && ui.popup == id((key(self.tab, i).as_str(), "select"));
        let mut order: Vec<usize> = (0..rows.len()).collect();
        order.sort_by_key(|i| open(ui, *i));
        for i in order {
            let r = spots[i];
            if r.b() < body.y || r.y > body.b() {
                continue;
            }
            if i > 0 {
                c.fill(RectF::new(r.x, r.y, r.w, 1.0), t.border);
            }
            self.row(ui, c, r, body, i, &rows[i]);
        }
    }
    /// The help line, or the problem with a shortcut.
    fn help(&self, r: &Row) -> String {
        match r.kind {
            Kind::Keys(f) => {
                let k = f(&mut self.cfg.hotkeys.clone()).clone();
                if self.listening.is_none() && crate::key_taken(&k) { tr("another program uses this key") } else { String::new() }
            }
            _ => r.help.clone(),
        }
    }
    fn row(&mut self, ui: &mut Ui, c: &Canvas, r: RectF, body: RectF, i: usize, row: &Row) {
        let t = self.theme;
        if let Kind::Look = row.kind {
            return self.look(ui, c, r);
        }
        let help = self.help(row);
        let text = RectF::new(r.x, r.y, r.w - FIELD - 16.0, r.h);
        if help.is_empty() {
            c.text(&tr(row.title), text, &ui_font(14.0), t.ink, Align::Left);
        } else {
            c.text(&tr(row.title), RectF::new(text.x, r.y + 10.0, text.w, 20.0), &ui_font(14.0), t.ink, Align::Left);
            c.text(&help, RectF::new(text.x, r.y + 31.0, text.w, 18.0), &ui_font(12.0), if matches!(row.kind, Kind::Keys(_)) { warn(&t) } else { t.muted }, Align::Left);
        }
        let f = RectF::new(r.r() - FIELD, r.cy() - 15.0, FIELD, 30.0);
        let k = key(self.tab, i);
        let base = mix(t.ink, t.surface, 0.06);
        match &row.kind {
            Kind::Look => {}
            Kind::Toggle(g) => {
                ui.toggle(c, r, &t, "", g(&mut self.cfg));
            }
            Kind::Start => {
                if ui.toggle(c, r, &t, "", &mut self.start) {
                    crate::set_start(self.start);
                }
            }
            Kind::Explorer => {
                if ui.toggle(c, r, &t, "", &mut self.explorer) {
                    if let Err(e) = crate::explorer::set(self.explorer) {
                        self.error = format!("{e:#}");
                        self.explorer = crate::explorer::active();
                    }
                }
            }
            Kind::Choice(items, cur, set) => {
                c.rrect(f, 6.0, base);
                if let Some(n) = ui.select(c, f, &t, &k, "", items, *cur, body) {
                    set(self, n);
                }
            }
            Kind::Text(g) => {
                ui.field(c, f, &t, id(&k), g(&mut self.cfg), "");
            }
            Kind::Name => {
                let p = std::path::PathBuf::from(&self.cfg.filename_template);
                let ext = p.extension().map_or("png".into(), |e| e.to_string_lossy().to_string());
                let mut s = p.with_extension("").to_string_lossy().to_string();
                if ui.field(c, f, &t, id(&k), &mut s, "") && !s.trim().is_empty() {
                    self.cfg.filename_template = format!("{}.{ext}", s.trim());
                }
            }
            Kind::Folder(g) => {
                ui.field(c, RectF::new(f.x, f.y, f.w - 38.0, f.h), &t, id(&k), g(&mut self.cfg), "");
                if ui.icon(c, RectF::new(f.r() - 34.0, f.y - 2.0, 34.0, 34.0), &t, "folder_open", 0.0, false, true, &tr("Choose")) {
                    let (g, h) = (*g, self.hwnd);
                    defer(move || {
                        if let Some(p) = output::ask_folder(HWND(h as *mut _)) {
                            with_view(|v| {
                                let before = v.cfg.clone();
                                *g(&mut v.cfg) = p.to_string_lossy().into();
                                v.store(&before);
                            });
                        }
                    });
                }
            }
            Kind::Keys(g) => {
                let on = self.listening == Some(i);
                let k = g(&mut self.cfg.hotkeys).clone();
                c.rrect(f, 6.0, base);
                if on {
                    c.frame(f.inset(0.5), 5.5, 1.0, t.accent);
                }
                let words = if on { tr("Press the keys") } else if k.is_empty() { tr("None") } else { k };
                if ui.button(c, f, &t, &words, false, true) {
                    if on {
                        self.listening = None;
                        stop();
                    } else {
                        self.listening = Some(i);
                        defer(listen);
                    }
                }
            }
            Kind::Button(name, act) => {
                let f = RectF::new(f.r() - 92.0, f.y, 92.0, f.h);
                c.rrect(f, 6.0, base);
                if ui.button(c, f, &t, &tr(name), false, true) {
                    defer(*act);
                }
            }
        }
    }
    /// Two small pictures that show the result.
    fn look(&mut self, ui: &mut Ui, c: &Canvas, r: RectF) {
        let t = self.theme;
        c.text(&tr("Window capture"), RectF::new(r.x, r.y + 2.0, r.w, 20.0), &ui_font(14.0), t.ink, Align::Left);
        let w = ((r.w - 16.0) / 2.0).min(220.0);
        for (i, name) in ["With space", "App only"].into_iter().enumerate() {
            let b = RectF::new(r.x + i as f32 * (w + 16.0), r.y + 32.0, w, 112.0);
            let only = i == 1;
            let on = self.cfg.window_only == only;
            let k = id(("look", i));
            let (hot, _, click) = ui.behave(k, RectF::new(b.x, b.y, b.w, b.h + 30.0), true);
            let h = ui.anim(k, hot as u32 as f32, 90.0);
            let s = ui.anim(k ^ 1, on as u32 as f32, 120.0);
            c.rrect(b, 8.0, mix(t.ink, t.surface, 0.05 + 0.03 * h));
            c.frame(b.inset(0.5), 7.5, 1.0, t.border);
            c.frame(b.inset(1.0), 7.0, 2.0, alpha(t.accent, s));
            // The picture edge, then the app inside it.
            let shot = RectF::new(b.cx() - 70.0, b.cy() - 42.0, 140.0, 84.0);
            let app = if only { shot } else { shot.inset(13.0) };
            let rad = 5.0;
            if !only {
                c.fill(shot, if t.dark { rgb(0) } else { rgb(0xffffff) });
            }
            c.rrect(app, rad, if t.dark { rgb(0x3f3f46) } else { rgb(0xa1a1aa) });
            c.clip(RectF::new(app.x, app.y + 12.0, app.w, app.h), || c.rrect(app, rad, if t.dark { rgb(0x71717a) } else { rgb(0xd4d4d8) }));
            for d in 0..3 {
                c.circle((app.r() - 7.0 - d as f32 * 7.0, app.y + 6.0), 1.6, rgb(0xf4f4f5));
            }
            c.text(&tr(name), RectF::new(b.x, b.b() + 8.0, b.w, 20.0), &ui_font(13.0), if on { t.ink } else { t.muted }, Align::Center);
            if click {
                self.cfg.window_only = only;
            }
        }
    }
    fn store(&mut self, before: &Config) {
        match self.cfg.store(before) {
            Ok(false) => {}
            Ok(true) => {
                self.error.clear();
                i18n::set(&self.cfg.language);
            }
            Err(e) => {
                self.cfg = before.clone();
                self.error = format!("{e:#}");
            }
        }
    }
}
fn key(tab: usize, i: usize) -> String {
    format!("settings {tab} {i}")
}
fn warn(t: &Theme) -> Color {
    if t.dark { rgb(0xf5b84c) } else { rgb(0x9a5b00) }
}
impl View for Settings {
    fn paint(&mut self, c: &Canvas, w: &Rc<Window>) -> bool {
        let (ww, wh) = w.size.get();
        self.draw(c, (ww as f32, wh as f32), w.scale())
    }
    fn event(&mut self, ev: Ev, w: &Rc<Window>) {
        let used = self.ui.event(&ev, w.scale());
        match ev {
            Ev::Close => {
                stop();
                return w.close();
            }
            Ev::Focus(false) => {
                self.listening = None;
                stop();
            }
            Ev::Key(VK_ESCAPE) if !used => {
                if self.ui.popup != 0 {
                    self.ui.popup = 0;
                } else {
                    return w.close();
                }
            }
            _ => {}
        }
        w.redraw();
    }
    fn cursor(&self) -> windows::core::PCWSTR {
        self.ui.cursor()
    }
}

// ---- reading a new shortcut ----
/// A keyboard hook sees PrintScreen and the Windows key, which a window does not get.
/// It lives only while a shortcut row waits.
struct Ear {
    hook: HHOOK,
    /// Keys whose press was taken; their release must not reach other programs.
    down: Vec<u32>,
    done: bool,
}
thread_local!(static EAR: RefCell<Option<Ear>> = const { RefCell::new(None) });

fn listen() {
    stop();
    crate::unbind();
    match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(heard), None, 0) } {
        Ok(hook) => EAR.set(Some(Ear { hook, down: vec![], done: false })),
        Err(e) => {
            crate::log(&format!("shortcut: {e}"));
            crate::reload();
        }
    }
}
/// Remove the hook and register the shortcuts again.
fn stop() {
    if let Some(e) = EAR.take() {
        unsafe {
            let _ = UnhookWindowsHookEx(e.hook);
        }
        defer(|| {
            crate::reload();
            with_view(|_| {});
        });
    }
}
extern "system" fn heard(n: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pass = || unsafe { CallNextHookEx(None, n, wp, lp) };
    if n != HC_ACTION as i32 {
        return pass();
    }
    let vk = unsafe { (*(lp.0 as *const KBDLLHOOKSTRUCT)).vkCode };
    let press = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
    let took = EAR.with_borrow_mut(|e| {
        let e = e.as_mut()?;
        if !press {
            let i = e.down.iter().position(|k| *k == vk)?;
            e.down.remove(i);
            if e.done && e.down.is_empty() {
                defer(stop);
            }
            return Some(None);
        }
        if !e.down.contains(&vk) {
            e.down.push(vk);
        }
        if e.done {
            return Some(None);
        }
        let has = |k: &[VIRTUAL_KEY]| e.down.iter().any(|d| k.iter().any(|k| k.0 as u32 == *d));
        let mods = [
            ("Win", has(&[VK_LWIN, VK_RWIN])),
            ("Ctrl", has(&[VK_CONTROL, VK_LCONTROL, VK_RCONTROL])),
            ("Alt", has(&[VK_MENU, VK_LMENU, VK_RMENU])),
            ("Shift", has(&[VK_SHIFT, VK_LSHIFT, VK_RSHIFT])),
        ];
        let got = combine(vk, mods)?;
        e.done = true;
        Some(Some(got))
    });
    match took {
        None if press && EAR.with_borrow(|e| e.is_some()) => LRESULT(1),
        None => pass(),
        Some(got) => {
            if let Some(g) = got {
                defer(move || heard_all(g));
            }
            LRESULT(1)
        }
    }
}
/// None waits for more keys, Some(None) cancels, Some("") clears.
pub fn combine(vk: u32, mods: [(&str, bool); 4]) -> Option<Option<String>> {
    let plain = !mods.iter().any(|m| m.1);
    match VIRTUAL_KEY(vk as u16) {
        VK_ESCAPE if plain => return Some(None),
        VK_BACK | VK_DELETE if plain => return Some(Some(String::new())),
        _ => {}
    }
    let name = crate::key_name(vk)?;
    // A plain letter would stop normal typing.
    let alone = matches!(VIRTUAL_KEY(vk as u16), VK_SNAPSHOT | VK_PAUSE | VK_SCROLL | VK_INSERT) || (VK_F1.0..=VK_F24.0).contains(&(vk as u16));
    let strong = mods[..3].iter().any(|m| m.1);
    if !alone && !strong {
        return None;
    }
    let mut v: Vec<&str> = mods.iter().filter(|m| m.1).map(|m| m.0).collect();
    v.push(&name);
    Some(Some(v.join("+")))
}
fn heard_all(got: Option<String>) {
    with_view(|v| {
        let (Some(i), Some(k)) = (v.listening.take(), got) else { return };
        if let Some(Row { kind: Kind::Keys(g), .. }) = v.rows().into_iter().nth(i) {
            let before = v.cfg.clone();
            *g(&mut v.cfg.hotkeys) = k;
            v.store(&before);
        }
    });
}
fn import_google_json() {
    let h = OPEN.with_borrow(|o| o.as_ref().and_then(|o| o.1.upgrade()).map_or(0, |v| v.borrow().hwnd));
    let Some(p) = output::ask_file_filter(HWND(h as *mut _), "Google OAuth JSON", "*.json") else { return };
    match crate::upload::import_google_client_json(&p) {
        Ok((id, secret)) => with_view(|v| {
            let before = v.cfg.clone();
            v.cfg.upload_google_client_id = id;
            v.cfg.upload_google_client_secret = secret;
            v.error.clear();
            v.store(&before);
        }),
        Err(e) => with_view(|v| v.error = format!("{e:#}")),
    }
}
fn google_sign_in() {
    let cfg = OPEN.with_borrow(|o| o.as_ref().and_then(|o| o.1.upgrade()).map(|v| v.borrow().cfg.clone())).unwrap_or_default();
    let ui = Remote::new();
    std::thread::spawn(move || {
        let r = crate::upload::sign_in_google(&cfg);
        ui.run(move || with_view(|v| match r {
            Ok(()) => {
                v.error.clear();
                output::toast(&tr("Signed in"), &tr("Google Drive and YouTube uploads are ready"), None);
            }
            Err(e) => v.error = format!("{e:#}"),
        }));
    });
}
fn google_sign_out() {
    crate::upload::google_sign_out();
    with_view(|v| v.error.clear());
}
