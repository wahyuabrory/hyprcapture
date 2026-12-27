//! Frameless, animated Settings window matching HyprCapture's achromatic Allo design system.
//! Every change writes to config.toml immediately.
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
use std::time::Instant;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const SIDE: f32 = 204.0;
const PAD: f32 = 30.0;
const FIELD: f32 = 236.0;
const HEADER: f32 = 54.0;
const TAB_H: f32 = 36.0;
const TAB_GAP: f32 = 4.0;
const TAB_TOP: f32 = 60.0;

const TABS: [(&str, &str, &str); 6] = [
    ("select_all", "Capture", "Window style, crosshair, and auto-scroll"),
    ("save", "Save", "Folder, file format, clipboard, and thumbnails"),
    ("radio_button_checked", "Record", "Video codec, audio mix, camera bubble, and clicks"),
    ("north_east", "Upload", "Google Drive, YouTube, S3/R2, and auto-caption"),
    ("keyboard", "Shortcuts", "Global hotkeys across all windows"),
    ("tune", "App", "Startup, File Explorer, language, and OCR"),
];
const SECONDS: [u32; 5] = [3, 5, 10, 20, 60];
const COUNTDOWN: [u32; 4] = [0, 3, 5, 10];
const LIMITS: [u32; 7] = [0, 5, 10, 30, 60, 300, 600];
const TYPES: [&str; 5] = ["png", "jpg", "bmp", "tif", "pdf"];

enum Kind {
    Section,
    Look,
    Toggle(fn(&mut Config) -> &mut bool),
    Choice(Vec<String>, usize, fn(&mut Settings, usize)),
    Text(fn(&mut Config) -> &mut String),
    Folder(fn(&mut Config) -> &mut String),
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
    prev_tab: usize,
    tab_at: Instant,
    born: Instant,
    error: String,
    start: bool,
    explorer: bool,
    devices: (Vec<(String, String)>, Vec<(String, String)>),
    cameras: Vec<String>,
    listening: Option<usize>,
    hwnd: isize,
    close_rect: RectF,
    close_now: bool,
}
type Open = (Weak<Window>, Weak<RefCell<Settings>>);
thread_local!(static OPEN: RefCell<Option<Open>> = const { RefCell::new(None) });
fn with_view(f: impl FnOnce(&mut Settings)) {
    if let Some((w, v)) = OPEN.with_borrow(|o| o.as_ref().and_then(|o| Some((o.0.upgrade()?, o.1.upgrade()?)))) {
        f(&mut v.borrow_mut());
        w.redraw();
    }
}

fn settings_theme() -> Theme {
    let dark = system_dark();
    if dark {
        Theme {
            dark: true,
            surface: rgb(0x161618),
            border: rgb(0x28282c),
            ink: rgb(0xf4f4f5),
            muted: rgb(0x9a9aa3),
            hover: rgb(0x202024),
            selected: rgb(0x26262b),
            accent: rgb(0xf4f4f5),
        }
    } else {
        Theme {
            dark: false,
            surface: rgb(0xffffff),
            border: rgb(0xe4e4e7),
            ink: rgb(0x18181b),
            muted: rgb(0x71717a),
            hover: rgb(0xf4f4f5),
            selected: rgb(0xebebef),
            accent: rgb(0x18181b),
        }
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
    let (w, h) = (((860.0 * m.scale) as i32).min(m.work.w), ((620.0 * m.scale) as i32).min(m.work.h));
    let r = Rect::new(m.work.x + (m.work.w - w) / 2, m.work.y + (m.work.h - h) / 2, w, h);
    let v = Rc::new(RefCell::new(Settings::new()));
    let title = format!("{} · HyprCapture", tr("Settings"));
    match Window::open(Options { title: &title, rect: r, style: WS_OVERLAPPEDWINDOW, ex: WINDOW_EX_STYLE(0), hdr: m.hdr }, v.clone()) {
        Ok(w) => {
            w.frameless((700.0, 480.0));
            v.borrow_mut().hwnd = w.hwnd.0 as isize;
            OPEN.set(Some((Rc::downgrade(&w), Rc::downgrade(&v))));
            w.show(true);
        }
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
        let now = Instant::now();
        Self {
            cfg,
            ui: Ui::default(),
            theme: settings_theme(),
            tab: 0,
            prev_tab: 0,
            tab_at: now,
            born: now,
            error,
            start: crate::starts_with_windows(),
            explorer: crate::explorer::active(),
            devices: crate::audio::devices(),
            cameras,
            listening: None,
            hwnd: 0,
            close_rect: RectF::default(),
            close_now: false,
        }
    }

    fn rows(&self) -> Vec<Row> {
        let c = &self.cfg;
        let sec = |title| Row { title, help: String::new(), kind: Kind::Section };
        let row = |title, help: &str, kind| Row { title, help: if help.is_empty() { String::new() } else { tr(help) }, kind };
        let words = |v: &[&str]| v.iter().map(|s| tr(s)).collect::<Vec<_>>();
        let time = |v: &[u32], zero: &str| v.iter().map(|s| if *s == 0 { tr(zero) } else if *s < 60 { format!("{s} s") } else { format!("{} min", s / 60) }).collect::<Vec<_>>();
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
                    sec("Capture behavior"),
                    row("Auto scroll", "Scroll automatically during scrolling capture", Kind::Toggle(|c| &mut c.scroll_auto)),
                    row("Crosshair", "Cross and dashed guides before selecting an area", Kind::Toggle(|c| &mut c.selection_guides)),
                    row("Detect windows", "Hover and click any window to capture it", Kind::Toggle(|c| &mut c.fusion_mode)),
                    row("Include the cursor", "", Kind::Toggle(|c| &mut c.include_cursor)),
                    row("Confirm before capture", "Adjust the selection first, then press Enter", Kind::Toggle(|c| &mut c.confirm_before_capture)),
                    row("Full screen takes", "", Kind::Choice(words(&["All monitors", "Current monitor", "Per monitor"]), c.fullscreen_scope.index(), |s, i| s.cfg.fullscreen_scope = FullScope::ALL[i])),
                ]);
                v
            }
            1 => {
                let ext = std::path::Path::new(&c.filename_template).extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase());
                let i = TYPES.iter().position(|t| ext.starts_with(t) || *t == "jpg" && ext == "jpeg").unwrap_or(0);
                let mut v = vec![
                    sec("Files"),
                    row("Save to a file", "", Kind::Toggle(|c| &mut c.save)),
                    Row { title: "Folder", help: expand(&c.save_dir).display().to_string(), kind: Kind::Folder(|c| &mut c.save_dir) },
                    row("File name", "%Y-%m-%d is the date, %H%M%S is the time", Kind::Name),
                    row("Format", "", Kind::Choice(["PNG", "JPEG", "BMP", "TIFF", "PDF (OCR)"].map(String::from).to_vec(), i, |s, i| {
                        let p = std::path::Path::new(&s.cfg.filename_template).with_extension(TYPES[i]);
                        s.cfg.filename_template = p.to_string_lossy().into();
                    })),
                    sec("Delivery"),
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
                    sec("Video and audio"),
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
                v.push(sec("Face and phone camera"));
                let mut cams = vec![tr("Off")];
                cams.extend(self.cameras.iter().cloned());
                let cam_i = if c.record_camera == "off" || c.record_camera.is_empty() { 0 } else { self.cameras.iter().position(|n| *n == c.record_camera).map_or(0, |i| i + 1) };
                v.push(row("Camera bubble", "Saved as a separate editable track", Kind::Choice(cams, cam_i, |s, i| {
                    s.cfg.record_camera = if i == 0 { "off".into() } else { s.cameras[i - 1].clone() };
                })));
                if c.record_camera != "off" && !c.record_camera.is_empty() {
                    v.push(row("Camera shape", "", Kind::Choice(words(&["Circle", "Rounded", "Phone frame"]), c.record_camera_shape.index(), |s, i| s.cfg.record_camera_shape = CameraShape::ALL[i])));
                    v.push(row("Mirror camera", "", Kind::Toggle(|c| &mut c.record_camera_mirror)));
                }
                v.push(sec("Motion"));
                v.push(row("Track mouse clicks", "Enables 1-click Auto-zoom and click ripples in the editor", Kind::Toggle(|c| &mut c.record_track_clicks)));
                v
            }
            3 => {
                let signed = crate::upload::google_signed_in();
                vec![
                    sec("Google Drive and YouTube"),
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
                    sec("Amazon S3 and S3-compatible (R2, B2, MinIO)"),
                    row("S3 Endpoint", "For example https://<account>.r2.cloudflarestorage.com", Kind::Text(|c| &mut c.upload_s3_endpoint)),
                    row("S3 Bucket", "", Kind::Text(|c| &mut c.upload_s3_bucket)),
                    row("S3 Region", "us-east-1 or auto for Cloudflare R2", Kind::Text(|c| &mut c.upload_s3_region)),
                    row("S3 Access Key", "", Kind::Text(|c| &mut c.upload_s3_access_key)),
                    row("S3 Secret Key", "", Kind::Text(|c| &mut c.upload_s3_secret_key)),
                    row("S3 Public URL", "Optional CDN URL prefix for copied links", Kind::Text(|c| &mut c.upload_s3_public_url)),
                    sec("Auto-caption and custom upload"),
                    row("Caption API URL", "Optional OpenAI/Groq Whisper URL (blank = local or Windows Speech)", Kind::Text(|c| &mut c.caption_api_url)),
                    row("Caption API Key", "Optional key for Whisper auto-caption", Kind::Text(|c| &mut c.caption_api_key)),
                    row("Caption model", "whisper-1 or whisper-large-v3-turbo", Kind::Text(|c| &mut c.caption_model)),
                    row("Custom upload command", "Use {file} for the exported path; printed URL is copied", Kind::Text(|c| &mut c.upload_custom_command)),
                ]
            }
            4 => vec![
                sec("Global shortcuts"),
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
                    sec("System"),
                    row("Start with Windows", "Launches immediately at login with UIAccess", Kind::Start),
                    row("Show in File Explorer", "Right-click images or videos to edit with HyprCapture", Kind::Explorer),
                    row("Language", "", Kind::Choice(lang, i, |s, i| s.cfg.language = if i == 0 { "auto".into() } else { i18n::LANGS[i - 1].into() })),
                    row("Remember toolbar choices", "", Kind::Toggle(|c| &mut c.remember_settings)),
                    sec("Text recognition"),
                    row("OCR engine", "", Kind::Choice(vec!["Windows".into(), "Tesseract".into(), "PaddleOCR".into(), tr("Own command")], c.ocr_engine.index(), |s, i| s.cfg.ocr_engine = OcrEngine::ALL[i])),
                ];
                if c.ocr_engine == OcrEngine::Command {
                    v.push(row("Command", "", Kind::Text(|c| &mut c.ocr_command)));
                }
                v.extend([
                    sec("Configuration files"),
                    row("Settings file", "%APPDATA%\\hyprcapture\\config.toml", Kind::Button("Open", || output::open_path(&path()))),
                    row("Script file", "Rune automation hooks (init.rn)", Kind::Button("Open", || output::open_path(&crate::script::ensure()))),
                ]);
                v
            }
        }
    }

    pub fn draw(&mut self, c: &Canvas, size: P, s: f32) -> bool {
        let before = self.cfg.clone();
        let t = self.theme;
        let (ww, wh) = (size.0 / s, size.1 / s);
        let open_k = ease(self.born.elapsed().as_secs_f32() / 0.16);
        let tab_k = ease(self.tab_at.elapsed().as_secs_f32() / 0.18);
        let mut ui = std::mem::take(&mut self.ui);
        let mut close_clicked = false;
        let mut animating = open_k < 1.0 || tab_k < 1.0;

        animating |= ui.frame(c, s, |ui, c| {
            // Keep full window interactive
            ui.panel(c, RectF::new(-9.0, -9.0, ww + 18.0, wh + 18.0), &t);
            c.layer(open_k, None, || {
                let side_bg = if t.dark { rgb(0x101012) } else { rgb(0xf5f5f7) };
                c.fill(RectF::new(0.0, 0.0, SIDE, wh), side_bg);
                let body = RectF::new(SIDE, 0.0, ww - SIDE, wh);
                c.fill(body, t.surface);
                c.fill(RectF::new(SIDE, 0.0, 1.0, wh), t.border);

                // Minimal brand header in sidebar (draggable area)
                c.text("HyprCapture", RectF::new(20.0, 18.0, SIDE - 32.0, 24.0), &Font { family: UI_FONT.into(), size: 15.0, weight: 600, italic: false }, t.ink, Align::Left);

                // Smoothly sliding active tab highlight + left hairline bar
                let y_of = |idx: usize| TAB_TOP + idx as f32 * (TAB_H + TAB_GAP);
                let pill_y = y_of(self.prev_tab) + (y_of(self.tab) - y_of(self.prev_tab)) * tab_k;
                let pill_r = RectF::new(12.0, pill_y, SIDE - 24.0, TAB_H);
                c.rrect(pill_r, 8.0, t.selected);
                c.frame(pill_r.inset(0.5), 7.5, 1.0, alpha(t.border, 0.9));
                c.rrect(RectF::new(12.0, pill_y + 9.0, 3.0, TAB_H - 18.0), 1.5, t.ink);

                // Sidebar tab buttons
                for (i, (icon, name, _)) in TABS.iter().enumerate() {
                    let r = RectF::new(12.0, y_of(i), SIDE - 24.0, TAB_H);
                    let key = id(("stab", i));
                    let (hot, _, click) = ui.behave(key, r, true);
                    let h = ui.anim(key, (hot && self.tab != i) as u32 as f32, 90.0);
                    if h > 0.01 {
                        c.rrect(r, 8.0, alpha(t.hover, h));
                    }
                    let ink = if self.tab == i { t.ink } else { mix(t.ink, t.muted, h * 0.5) };
                    c.icon(icon, RectF::new(r.x + 12.0, r.cy() - 9.0, 18.0, 18.0), 18.0, 0.0, ink);
                    c.text(&tr(name), RectF::new(r.x + 38.0, r.y, r.w - 46.0, r.h), &Font { family: UI_FONT.into(), size: 13.5, weight: if self.tab == i { 500 } else { 400 }, italic: false }, ink, Align::Left);
                    if click && self.tab != i {
                        self.prev_tab = self.tab;
                        self.tab = i;
                        self.tab_at = Instant::now();
                        self.listening = None;
                        ui.popup = 0;
                        stop();
                    }
                }

                // Frameless top header inside body + crisp circular close button
                let cr = RectF::new(ww - 44.0, 14.0, 30.0, 30.0);
                self.close_rect = cr;
                let (c_hot, _, c_click) = ui.behave(id("settings_close"), cr, true);
                let ch = ui.anim(id("settings_close"), c_hot as u32 as f32, 90.0);
                if ch > 0.01 {
                    c.circle((cr.cx(), cr.cy()), 14.0, alpha(t.hover, ch));
                }
                c.icon("close", RectF::new(cr.cx() - 8.0, cr.cy() - 8.0, 16.0, 16.0), 16.0, 0.0, if c_hot { t.ink } else { t.muted });
                if c_click {
                    close_clicked = true;
                }

                // Body content with smooth cross-fade + subtle upward glide on tab switch
                let content_box = RectF::new(SIDE, HEADER, ww - SIDE, (wh - HEADER).max(1.0));
                c.text(&tr(TABS[self.tab].1), RectF::new(SIDE + PAD, 14.0, ww - SIDE - PAD - 56.0, 26.0), &Font { family: UI_FONT.into(), size: 19.0, weight: 600, italic: false }, t.ink, Align::Left);
                c.text(&tr(TABS[self.tab].2), RectF::new(SIDE + PAD, 38.0, ww - SIDE - PAD - 56.0, 16.0), &ui_font(12.0), t.muted, Align::Left);
                c.fill(RectF::new(SIDE, HEADER + 6.0, ww - SIDE, 1.0), alpha(t.border, 0.7));

                let slide_y = (1.0 - tab_k) * 8.0;
                c.clip(RectF::new(SIDE, HEADER + 7.0, ww - SIDE, (wh - HEADER - 7.0).max(1.0)), || {
                    c.layer(tab_k.max(0.05), None, || {
                        self.page(ui, c, content_box, slide_y);
                    });
                });

                // Crisp 1px outer border around the frameless rounded window
                c.frame(RectF::new(0.5, 0.5, ww - 1.0, wh - 1.0), 12.0, 1.0, alpha(t.border, 0.9));
            });
        });

        self.ui = ui;
        self.store(&before);
        if close_clicked {
            self.close_now = true;
        }
        animating
    }

    fn page(&mut self, ui: &mut Ui, c: &Canvas, body: RectF, slide_y: f32) {
        let t = self.theme;
        let w = (body.w - 2.0 * PAD).min(640.0);
        let rows = self.rows();
        let heights: Vec<f32> = rows
            .iter()
            .map(|r| match r.kind {
                Kind::Section => 36.0,
                Kind::Look => 176.0,
                _ if self.help(r).is_empty() => 46.0,
                _ => 58.0,
            })
            .collect();
        let err_h = if self.error.is_empty() { 0.0 } else { 42.0 };
        let full = 16.0 + err_h + heights.iter().sum::<f32>() + 28.0;
        let scroll_area = RectF::new(body.x, body.y + 8.0, body.w, (body.h - 8.0).max(1.0));
        let off = ui.scroll_of(id(("settings_sc", self.tab)), scroll_area, full);
        let x = body.x + PAD;
        let mut y = body.y + 18.0 + slide_y - off;

        if !self.error.is_empty() {
            let er = RectF::new(x, y, w, 32.0);
            c.rrect(er, 6.0, alpha(warn(&t), 0.12));
            c.frame(er.inset(0.5), 5.5, 1.0, alpha(warn(&t), 0.4));
            c.text(&self.error, er.inset(10.0), &ui_font(12.5), warn(&t), Align::Left);
            y += err_h;
        }

        let mut prev_was_row = false;
        for (i, (row, &h)) in rows.iter().zip(heights.iter()).enumerate() {
            if matches!(row.kind, Kind::Section) {
                let sy = y + if prev_was_row { 14.0 } else { 4.0 };
                c.text(&tr(row.title), RectF::new(x, sy, w, 18.0), &Font { family: UI_FONT.into(), size: 12.0, weight: 600, italic: false }, t.muted, Align::Left);
                y += h;
                prev_was_row = false;
                continue;
            }
            if prev_was_row {
                c.fill(RectF::new(x, y, w, 1.0), alpha(t.border, 0.55));
            }
            self.row(ui, c, RectF::new(x, y, w, h), body, row, i);
            y += h;
            prev_was_row = true;
        }
    }

    fn help(&self, row: &Row) -> String {
        if let Kind::Keys(g) = row.kind {
            let mut hk = self.cfg.hotkeys.clone();
            let k = g(&mut hk);
            if !k.is_empty() && crate::key_taken(k) {
                return tr("Another program uses this key");
            }
        }
        row.help.clone()
    }

    fn draw_switch(&self, ui: &mut Ui, c: &Canvas, r: RectF, key: u64, on: &mut bool) -> bool {
        let t = self.theme;
        let (hot, _, click) = ui.behave(key, r, true);
        if click {
            *on = !*on;
        }
        let s = ui.anim(key, *on as u32 as f32, 140.0);
        let h = ui.anim(key ^ 99, hot as u32 as f32, 90.0);
        let sw = RectF::new(r.r() - 38.0, r.cy() - 10.0, 38.0, 20.0);
        let track_off = if t.dark { rgb(0x2c2c31) } else { rgb(0xd4d4d8) };
        let track_on = if t.dark { rgb(0xf4f4f5) } else { rgb(0x18181b) };
        let thumb_off = if t.dark { rgb(0xa1a1aa) } else { rgb(0xffffff) };
        let thumb_on = if t.dark { rgb(0x141416) } else { rgb(0xffffff) };
        c.rrect(sw, 10.0, mix(track_on, track_off, s));
        c.frame(sw.inset(0.5), 9.5, 1.0, alpha(t.border, (1.0 - s) * 0.8));
        c.circle((sw.x + 10.0 + 18.0 * s, sw.cy()), 7.0 + 0.5 * h, mix(thumb_on, thumb_off, s));
        click
    }

    fn row(&mut self, ui: &mut Ui, c: &Canvas, r: RectF, body: RectF, row: &Row, i: usize) {
        let t = self.theme;
        if let Kind::Look = row.kind {
            return self.look(ui, c, r);
        }
        let help = self.help(row);
        let text = RectF::new(r.x, r.y, r.w - FIELD - 18.0, r.h);
        if help.is_empty() {
            c.text(&tr(row.title), text, &ui_font(13.5), t.ink, Align::Left);
        } else {
            c.text(&tr(row.title), RectF::new(text.x, r.y + 9.0, text.w, 19.0), &ui_font(13.5), t.ink, Align::Left);
            c.text(&help, RectF::new(text.x, r.y + 30.0, text.w, 17.0), &ui_font(12.0), if matches!(row.kind, Kind::Keys(_)) { warn(&t) } else { t.muted }, Align::Left);
        }
        let f = RectF::new(r.r() - FIELD, r.cy() - 15.0, FIELD, 30.0);
        let k = key(self.tab, i);
        let ctrl_bg = if t.dark { rgb(0x202024) } else { rgb(0xf4f4f5) };
        match &row.kind {
            Kind::Section | Kind::Look => {}
            Kind::Toggle(g) => {
                let mut val = *g(&mut self.cfg);
                if self.draw_switch(ui, c, r, id(&k), &mut val) {
                    *g(&mut self.cfg) = val;
                }
            }
            Kind::Start => {
                let mut val = self.start;
                if self.draw_switch(ui, c, r, id(&k), &mut val) {
                    self.start = val;
                    crate::set_start(self.start);
                }
            }
            Kind::Explorer => {
                let mut val = self.explorer;
                if self.draw_switch(ui, c, r, id(&k), &mut val) {
                    self.explorer = val;
                    if let Err(e) = crate::explorer::set(self.explorer) {
                        self.error = format!("{e:#}");
                        self.explorer = crate::explorer::active();
                    }
                }
            }
            Kind::Choice(items, cur, set) => {
                c.rrect(f, 7.0, ctrl_bg);
                c.frame(f.inset(0.5), 6.5, 1.0, t.border);
                if let Some(n) = ui.select(c, f, &t, &k, "", items, *cur, body) {
                    set(self, n);
                }
            }
            Kind::Text(g) => {
                ui.field(c, f, &t, id(&k), g(&mut self.cfg), "");
                c.frame(f.inset(0.5), 5.0, 1.0, alpha(t.border, 0.7));
            }
            Kind::Name => {
                let p = std::path::PathBuf::from(&self.cfg.filename_template);
                let ext = p.extension().map_or("png".into(), |e| e.to_string_lossy().to_string());
                let mut s = p.with_extension("").to_string_lossy().to_string();
                if ui.field(c, f, &t, id(&k), &mut s, "") && !s.trim().is_empty() {
                    self.cfg.filename_template = format!("{}.{ext}", s.trim());
                }
                c.frame(f.inset(0.5), 5.0, 1.0, alpha(t.border, 0.7));
            }
            Kind::Folder(g) => {
                let fld = RectF::new(f.x, f.y, f.w - 36.0, f.h);
                ui.field(c, fld, &t, id(&k), g(&mut self.cfg), "");
                c.frame(fld.inset(0.5), 5.0, 1.0, alpha(t.border, 0.7));
                if ui.icon(c, RectF::new(f.r() - 32.0, f.y - 1.0, 32.0, 32.0), &t, "folder_open", 0.0, false, true, &tr("Choose")) {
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
                c.rrect(f, 7.0, if on { t.selected } else { ctrl_bg });
                c.frame(f.inset(0.5), 6.5, 1.0, if on { t.ink } else { t.border });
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
                let bf = RectF::new(f.r() - 96.0, f.y, 96.0, f.h);
                c.rrect(bf, 7.0, ctrl_bg);
                c.frame(bf.inset(0.5), 6.5, 1.0, t.border);
                if ui.button(c, bf, &t, &tr(name), false, true) {
                    defer(*act);
                }
            }
        }
    }

    /// Clean redesigned Window Capture visual picker (achromatic tactile cards, smooth check transition).
    fn look(&mut self, ui: &mut Ui, c: &Canvas, r: RectF) {
        let t = self.theme;
        c.text(&tr("Window capture"), RectF::new(r.x, r.y + 2.0, r.w, 20.0), &Font { family: UI_FONT.into(), size: 12.0, weight: 600, italic: false }, t.muted, Align::Left);
        let w = ((r.w - 16.0) / 2.0).min(236.0);
        for (i, (name, sub)) in [("With space", "Keep drop shadow & margin"), ("App only", "Pure window, round corners")].into_iter().enumerate() {
            let b = RectF::new(r.x + i as f32 * (w + 16.0), r.y + 28.0, w, 104.0);
            let only = i == 1;
            let on = self.cfg.window_only == only;
            let k = id(("look", i));
            let (hot, _, click) = ui.behave(k, RectF::new(b.x, b.y, b.w, b.h + 40.0), true);
            let h = ui.anim(k, hot as u32 as f32, 110.0);
            let s = ui.anim(k ^ 1, on as u32 as f32, 150.0);

            let card_bg = if t.dark { mix(rgb(0x222227), rgb(0x1b1b1f), h.max(s * 0.6)) } else { mix(rgb(0xededf0), rgb(0xf6f6f8), h.max(s * 0.6)) };
            let lift = -1.5 * h;
            let cb = b.offset(0.0, lift);
            c.rrect(cb, 10.0, card_bg);
            c.frame(cb.inset(0.5), 9.5, 1.0 + 0.5 * s, mix(t.ink, t.border, s));

            // Minimalist mini-window mockup
            let shot = RectF::new(cb.cx() - 64.0, cb.cy() - 36.0, 128.0, 72.0);
            let app = if only { shot } else { shot.inset(11.0) };
            let rad = 6.0;
            if !only {
                c.rrect(shot, 6.0, if t.dark { rgb(0x0c0c0e) } else { rgb(0xe4e4e7) });
            }
            c.rrect(app, rad, if t.dark { rgb(0x2e2e34) } else { rgb(0xffffff) });
            c.frame(app.inset(0.5), rad - 0.5, 1.0, alpha(t.ink, 0.16));
            c.clip(RectF::new(app.x, app.y + 13.0, app.w, app.h), || {
                c.rrect(app, rad, if t.dark { rgb(0x3a3a42) } else { rgb(0xf4f4f5) });
            });
            for d in 0..3 {
                c.circle((app.x + 8.0 + d as f32 * 6.5, app.y + 6.5), 1.8, alpha(t.muted, 0.7));
            }

            // Crisp active check badge top-right
            if s > 0.02 {
                let br = (cb.r() - 14.0, cb.y + 14.0);
                c.circle(br, 7.5 * s, alpha(t.ink, s));
                c.icon("check", RectF::new(br.0 - 5.0, br.1 - 5.0, 10.0, 10.0), 10.0, 0.0, alpha(t.surface, s));
            }

            c.text(&tr(name), RectF::new(b.x, b.b() + 8.0, b.w, 18.0), &Font { family: UI_FONT.into(), size: 13.0, weight: if on { 500 } else { 400 }, italic: false }, if on { t.ink } else { t.muted }, Align::Left);
            c.text(&tr(sub), RectF::new(b.x, b.b() + 26.0, b.w, 15.0), &ui_font(11.5), t.muted, Align::Left);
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
        let again = self.draw(c, (ww as f32, wh as f32), w.scale());
        if self.close_now {
            self.close_now = false;
            stop();
            w.close();
            return false;
        }
        again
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
                    stop();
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
    fn moves_window(&self, p: P, s: f32) -> bool {
        let p = (p.0 / s, p.1 / s);
        p.1 < HEADER && !self.close_rect.has(p)
    }
}

// ---- reading a new shortcut ----
struct Ear {
    hook: HHOOK,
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
extern "system" fn heard(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pass = || unsafe { CallNextHookEx(None, code, wp, lp) };
    if code < 0 {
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
pub fn combine(vk: u32, mods: [(&str, bool); 4]) -> Option<Option<String>> {
    let plain = !mods.iter().any(|m| m.1);
    match VIRTUAL_KEY(vk as u16) {
        VK_ESCAPE if plain => return Some(None),
        VK_BACK | VK_DELETE if plain => return Some(Some(String::new())),
        _ => {}
    }
    let name = crate::key_name(vk)?;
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
