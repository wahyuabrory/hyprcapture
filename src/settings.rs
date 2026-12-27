//! Frameless Settings window modeled after Recordly's calm rail + grouped-card layout.
//! Supports consistent Light / Dark / System theming and live UI font customization.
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
use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::BOOL;

const SIDE: f32 = 204.0;
const PAD_X: f32 = 34.0;
const FIELD: f32 = 246.0;
const DRAG_H: f32 = 48.0;
const TAB_H: f32 = 38.0;
const TAB_GAP: f32 = 4.0;
const TAB_TOP: f32 = 58.0;

const TABS: [(&str, &str, &str); 6] = [
    ("tune", "General", "Appearance, interface font, language, and system"),
    ("select_all", "Capture", "Window style, crosshair guides, and auto-scroll"),
    ("videocam", "Recording", "Video codec, audio mix, camera bubble, and cursor"),
    ("save", "Files", "Folders, file format, clipboard, and thumbnails"),
    ("cloud_upload", "Upload", "Google Drive, YouTube, S3/R2, and auto-caption"),
    ("keyboard", "Shortcuts", "Global hotkeys across all windows"),
];
const SECONDS: [u32; 5] = [3, 5, 10, 20, 60];
const COUNTDOWN: [u32; 4] = [0, 3, 5, 10];
const LIMITS: [u32; 7] = [0, 5, 10, 30, 60, 300, 600];
const TYPES: [&str; 5] = ["png", "jpg", "bmp", "tif", "pdf"];

enum Kind {
    Section,
    Appearance,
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
    scroll_target: [f32; 6],
    scroll_cur: [f32; 6],
    last_frame: Option<Instant>,
    error: String,
    start: bool,
    explorer: bool,
    devices: (Vec<(String, String)>, Vec<(String, String)>),
    cameras: Vec<String>,
    fonts: Vec<String>,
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
    let dark = app_dark();
    if dark {
        Theme {
            dark: true,
            surface: rgb(0x161618),
            border: rgb(0x27272c),
            ink: rgb(0xf4f4f5),
            muted: rgb(0x9a9aa4),
            hover: rgb(0x212126),
            selected: rgb(0x27272d),
            accent: rgb(0x3b82f6),
        }
    } else {
        Theme {
            dark: false,
            surface: rgb(0xffffff),
            border: rgb(0xe4e4e7),
            ink: rgb(0x18181b),
            muted: rgb(0x71717a),
            hover: rgb(0xf3f3f5),
            selected: rgb(0xebebef),
            accent: rgb(0x2563eb),
        }
    }
}

fn sync_dwm_dark(hwnd: HWND, dark: bool) {
    unsafe {
        let on = BOOL(dark as i32);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&on as *const BOOL).cast(), 4);
    }
}

pub fn open() {
    if let Some(w) = OPEN.with_borrow(|o| o.as_ref().and_then(|o| o.0.upgrade())) {
        unsafe {
            let _ = ShowWindow(w.hwnd, SW_RESTORE);
        }
        w.bring_to_front();
        return;
    }
    let mons = monitors();
    let c = cursor_pos();
    let Some(m) = mons.iter().find(|m| m.rect.has(c.0, c.1)).or(mons.first()) else { return };
    let (w, h) = (((900.0 * m.scale) as i32).min(m.work.w), ((650.0 * m.scale) as i32).min(m.work.h));
    let r = Rect::new(m.work.x + (m.work.w - w) / 2, m.work.y + (m.work.h - h) / 2, w, h);
    let v = Rc::new(RefCell::new(Settings::new()));
    let dark = v.borrow().theme.dark;
    let title = format!("{} · HyprCapture", tr("Settings"));
    match Window::open(Options { title: &title, rect: r, style: WS_OVERLAPPEDWINDOW, ex: WINDOW_EX_STYLE(0), hdr: m.hdr }, v.clone()) {
        Ok(w) => {
            sync_dwm_dark(w.hwnd, dark);
            w.frameless((740.0, 500.0));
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
        set_app_theme(cfg.theme);
        set_ui_font(&cfg.ui_font);
        let cameras = crate::record::ffmpeg(&cfg).map(|e| crate::camera::devices(&e)).unwrap_or_default();
        let fonts = output::font_families();
        Self {
            cfg,
            ui: Ui::default(),
            theme: settings_theme(),
            tab: 0,
            scroll_target: [0.0; 6],
            scroll_cur: [0.0; 6],
            last_frame: None,
            error,
            start: crate::starts_with_windows(),
            explorer: crate::explorer::active(),
            devices: crate::audio::devices(),
            cameras,
            fonts,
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
            // 0: General (Recordly-style Appearance picker, UI Font, Language, System, OCR, Config)
            0 => {
                let names = ["English", "简体中文", "繁體中文", "日本語", "Deutsch", "Français", "Español", "한국어"];
                let lang: Vec<String> = std::iter::once(tr("Follow system")).chain(names.map(String::from)).collect();
                let lang_i = i18n::LANGS.iter().position(|l| *l == c.language).map_or(0, |i| i + 1);
                let font_labels: Vec<String> = self.fonts.iter().enumerate().map(|(i, f)| if i == 0 { format!("{f} (Built-in)") } else { f.clone() }).collect();
                let font_i = self.fonts.iter().position(|f| f.eq_ignore_ascii_case(&c.ui_font)).unwrap_or(0);
                let mut v = vec![
                    row("Appearance", "", Kind::Appearance),
                    sec("Typography and language"),
                    row("Interface font", "Applies to menus, toolbars, settings, and editors", Kind::Choice(font_labels, font_i, |s, i| {
                        if let Some(f) = s.fonts.get(i).cloned() {
                            s.cfg.ui_font = f.clone();
                            set_ui_font(&f);
                        }
                    })),
                    row("Language", "", Kind::Choice(lang, lang_i, |s, i| s.cfg.language = if i == 0 { "auto".into() } else { i18n::LANGS[i - 1].into() })),
                    sec("System"),
                    row("Start with Windows", "Launches immediately at login with UIAccess", Kind::Start),
                    row("Show in File Explorer", "Right-click images or videos to edit with HyprCapture", Kind::Explorer),
                    row("Remember toolbar choices", "Keep last capture and recording selections", Kind::Toggle(|c| &mut c.remember_settings)),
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
            // 1: Capture
            1 => {
                let mut v = vec![row("Window capture", "", Kind::Look)];
                if !c.window_only {
                    v.push(sec("Window backdrop"));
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
            // 2: Recording
            2 => {
                let fps = c.fps_options();
                let mut v = vec![
                    sec("Video and audio"),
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
                v.push(row("Default camera", "Also toggleable directly in the recording bar", Kind::Choice(cams, cam_i, |s, i| {
                    s.cfg.record_camera = if i == 0 { "off".into() } else { s.cameras[i - 1].clone() };
                })));
                if c.record_camera != "off" && !c.record_camera.is_empty() {
                    v.push(row("Camera shape", "", Kind::Choice(words(&["Circle", "Rounded", "Phone frame"]), c.record_camera_shape.index(), |s, i| s.cfg.record_camera_shape = CameraShape::ALL[i])));
                    v.push(row("Mirror camera", "", Kind::Toggle(|c| &mut c.record_camera_mirror)));
                }
                v.push(sec("Motion and cursor"));
                v.push(row("Track cursor and clicks", "Enables adaptive vector cursor, Auto-zoom, and click ripples", Kind::Toggle(|c| &mut c.record_track_clicks)));
                v
            }
            // 3: Files
            3 => {
                let ext = std::path::Path::new(&c.filename_template).extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase());
                let i = TYPES.iter().position(|t| ext.starts_with(t) || *t == "jpg" && ext == "jpeg").unwrap_or(0);
                let mut v = vec![
                    sec("Screenshots"),
                    row("Save to a file", "", Kind::Toggle(|c| &mut c.save)),
                    Row { title: "Screenshot folder", help: expand(&c.save_dir).display().to_string(), kind: Kind::Folder(|c| &mut c.save_dir) },
                    row("File name", "%Y-%m-%d is the date, %H%M%S is the time", Kind::Name),
                    row("Format", "", Kind::Choice(["PNG", "JPEG", "BMP", "TIFF", "PDF (OCR)"].map(String::from).to_vec(), i, |s, i| {
                        let p = std::path::Path::new(&s.cfg.filename_template).with_extension(TYPES[i]);
                        s.cfg.filename_template = p.to_string_lossy().into();
                    })),
                    sec("Recordings"),
                    Row { title: "Recordings folder", help: expand(&c.record_save_dir).display().to_string(), kind: Kind::Folder(|c| &mut c.record_save_dir) },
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
            // 4: Upload
            4 => {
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
            // 5: Shortcuts
            _ => vec![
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
        }
    }

    pub fn draw(&mut self, c: &Canvas, size: P, s: f32) -> bool {
        let before = self.cfg.clone();
        self.theme = settings_theme();
        let t = self.theme;
        let (ww, wh) = (size.0 / s, size.1 / s);
        let now = Instant::now();
        let dt = self.last_frame.map_or(0.016, |l| (now - l).as_secs_f32()).min(0.05);
        self.last_frame = Some(now);

        let mut ui = std::mem::take(&mut self.ui);
        let mut close_clicked = false;
        let mut scroll_anim = false;

        let ui_anim = ui.frame(c, s, |ui, c| {
            ui.cover(RectF::new(0.0, 0.0, ww, wh));

            // Quiet Recordly-style left navigation rail + clean single-surface main pane
            let side_bg = if t.dark { rgb(0x111113) } else { rgb(0xf4f4f6) };
            c.fill(RectF::new(0.0, 0.0, SIDE, wh), side_bg);
            let body = RectF::new(SIDE, 0.0, (ww - SIDE).max(1.0), wh);
            c.fill(body, t.surface);
            c.fill(RectF::new(SIDE, 0.0, 1.0, wh), t.border);

            // Clean rail title ("Settings", aligned to rail inset)
            c.text(&tr("Settings"), RectF::new(20.0, 18.0, SIDE - 32.0, 26.0), &ui_bold(15.5), t.ink, Align::Left);

            // Calm sidebar navigation rows (instant crisp selection, subtle 80ms hover only)
            for (i, (icon, name, _)) in TABS.iter().enumerate() {
                let r = RectF::new(10.0, TAB_TOP + i as f32 * (TAB_H + TAB_GAP), SIDE - 20.0, TAB_H);
                let key = id(("stab", i));
                let (hot, _, click) = ui.behave(key, r, true);
                let active = self.tab == i;
                let h = ui.anim(key, (hot && !active) as u32 as f32, 80.0);
                if active {
                    c.rrect(r, 8.0, t.selected);
                } else if h > 0.01 {
                    c.rrect(r, 8.0, alpha(t.hover, h));
                }
                let ink = if active { t.ink } else { mix(t.ink, t.muted, h * 0.55) };
                c.icon(icon, RectF::new(r.x + 12.0, r.cy() - 9.0, 18.0, 18.0), 18.0, 0.0, ink);
                let tab_font = if active { ui_medium(13.5) } else { ui_font(13.5) };
                c.text(&tr(name), RectF::new(r.x + 38.0, r.y, r.w - 46.0, r.h), &tab_font, ink, Align::Left);
                if click && !active {
                    self.tab = i;
                    self.listening = None;
                    ui.popup = 0;
                    stop();
                }
            }

            // Quiet scrollable main pane (no heavy fixed header bar — spacious like Recordly)
            scroll_anim = self.page(ui, c, body, dt);

            // Minimal floating close button top-right
            let cr = RectF::new(ww - 44.0, 14.0, 30.0, 30.0);
            self.close_rect = cr;
            let (c_hot, _, c_click) = ui.behave(id("settings_close"), cr, true);
            let ch = ui.anim(id("settings_close"), c_hot as u32 as f32, 80.0);
            if ch > 0.01 {
                c.circle((cr.cx(), cr.cy()), 14.0, alpha(t.hover, ch));
            }
            c.icon("close", RectF::new(cr.cx() - 8.0, cr.cy() - 8.0, 16.0, 16.0), 16.0, 0.0, if c_hot { t.ink } else { t.muted });
            if c_click {
                close_clicked = true;
            }
        });

        self.ui = ui;
        self.store(&before);
        if self.cfg.theme != before.theme {
            set_app_theme(self.cfg.theme);
            self.theme = settings_theme();
            if self.hwnd != 0 {
                sync_dwm_dark(HWND(self.hwnd as *mut _), self.theme.dark);
            }
        }
        if close_clicked {
            self.close_now = true;
        }
        let again = ui_anim || scroll_anim;
        if !again {
            self.last_frame = None;
        }
        again
    }

    /// Render the Recordly-style spacious category header and softly grouped hairline cards.
    fn page(&mut self, ui: &mut Ui, c: &Canvas, body: RectF, dt: f32) -> bool {
        let t = self.theme;
        let w = (body.w - 2.0 * PAD_X).min(630.0);
        let rows = self.rows();

        // Partition rows into standalone blocks (Appearance / Look) and grouped hairline cards.
        enum Block {
            Visual(usize),
            Group { title: Option<&'static str>, items: Vec<usize> },
        }
        let mut blocks: Vec<Block> = vec![];
        let mut pending_title: Option<&'static str> = None;
        for (i, r) in rows.iter().enumerate() {
            match r.kind {
                Kind::Section => {
                    pending_title = Some(r.title);
                }
                Kind::Appearance | Kind::Look => {
                    pending_title = None;
                    blocks.push(Block::Visual(i));
                }
                _ => {
                    if let Some(title) = pending_title.take() {
                        blocks.push(Block::Group { title: Some(title), items: vec![i] });
                    } else if let Some(Block::Group { items, .. }) = blocks.last_mut() {
                        items.push(i);
                    } else {
                        blocks.push(Block::Group { title: None, items: vec![i] });
                    }
                }
            }
        }

        let heights: Vec<f32> = rows
            .iter()
            .map(|r| match r.kind {
                Kind::Appearance => 152.0,
                Kind::Look => 172.0,
                _ if self.help(r).is_empty() => 50.0,
                _ => 62.0,
            })
            .collect();

        let header_h = 62.0;
        let err_h = if self.error.is_empty() { 0.0 } else { 44.0 };
        let mut total_h = 26.0 + header_h + err_h + 28.0;
        for (bi, b) in blocks.iter().enumerate() {
            if bi > 0 {
                total_h += 20.0;
            }
            match b {
                Block::Visual(idx) => total_h += heights[*idx],
                Block::Group { title, items } => {
                    if title.is_some() {
                        total_h += 26.0;
                    }
                    total_h += items.iter().map(|&idx| heights[idx]).sum::<f32>();
                }
            }
        }

        // Smooth damped scroll (no jagged 60px jumps)
        let max_scroll = (total_h - body.h).max(0.0);
        let tab = self.tab;
        if body.has(ui.mouse) && ui.wheel != 0.0 {
            self.scroll_target[tab] = (self.scroll_target[tab] - ui.wheel * 64.0).clamp(0.0, max_scroll);
        }
        self.scroll_target[tab] = self.scroll_target[tab].clamp(0.0, max_scroll);
        let diff = self.scroll_target[tab] - self.scroll_cur[tab];
        let scroll_anim = if diff.abs() < 0.4 {
            self.scroll_cur[tab] = self.scroll_target[tab];
            false
        } else {
            self.scroll_cur[tab] += diff * (1.0 - (-dt * 22.0).exp());
            true
        };
        let off = self.scroll_cur[tab];

        let x = body.x + PAD_X;
        let mut y = body.y + 24.0 - off;
        let group_bg = if t.dark { rgb(0x1b1b1f) } else { rgb(0xf8f8fa) };
        let group_bd = if t.dark { rgb(0x28282f) } else { rgb(0xe7e7ec) };

        c.clip(body, || {
            // Category headline & subtitle inside the scrollable flow (Recordly style)
            c.text(&tr(TABS[tab].1), RectF::new(x, y, w - 36.0, 28.0), &ui_bold(20.0), t.ink, Align::Left);
            c.text(&tr(TABS[tab].2), RectF::new(x, y + 30.0, w - 36.0, 18.0), &ui_font(13.0), t.muted, Align::Left);
            y += header_h;

            if !self.error.is_empty() {
                let er = RectF::new(x, y, w, 34.0);
                c.rrect(er, 8.0, alpha(warn(&t), 0.12));
                c.frame(er.inset(0.5), 7.5, 1.0, alpha(warn(&t), 0.4));
                c.text(&self.error, er.inset(10.0), &ui_font(12.5), warn(&t), Align::Left);
                y += err_h;
            }

            for (bi, b) in blocks.iter().enumerate() {
                if bi > 0 {
                    y += 20.0;
                }
                match b {
                    Block::Visual(idx) => {
                        let r = &rows[*idx];
                        let h = heights[*idx];
                        let rect = RectF::new(x, y, w, h);
                        match r.kind {
                            Kind::Appearance => self.appearance_picker(ui, c, rect),
                            Kind::Look => self.look(ui, c, rect),
                            _ => {}
                        }
                        y += h;
                    }
                    Block::Group { title, items } => {
                        if let Some(sec_title) = title {
                            c.text(&tr(sec_title), RectF::new(x + 2.0, y, w, 18.0), &ui_bold(12.5), t.muted, Align::Left);
                            y += 26.0;
                        }
                        let gh: f32 = items.iter().map(|&idx| heights[idx]).sum();
                        let gr = RectF::new(x, y, w, gh);
                        c.rrect(gr, 12.0, group_bg);
                        c.frame(gr.inset(0.5), 11.5, 1.0, group_bd);

                        let mut ry = y;
                        for (pos, &idx) in items.iter().enumerate() {
                            let r = &rows[idx];
                            let h = heights[idx];
                            if pos > 0 {
                                c.fill(RectF::new(x + 16.0, ry, w - 32.0, 1.0), alpha(group_bd, 0.85));
                            }
                            self.row(ui, c, RectF::new(x + 16.0, ry, w - 32.0, h), body, r, idx);
                            ry += h;
                        }
                        y += gh;
                    }
                }
            }

            // Subtle thin scrollbar thumb when scrollable
            if max_scroll > 1.0 {
                let track_h = (body.h - 24.0).max(40.0);
                let thumb_h = ((body.h / total_h) * track_h).clamp(28.0, track_h);
                let frac = (off / max_scroll).clamp(0.0, 1.0);
                let ty = body.y + 12.0 + frac * (track_h - thumb_h);
                c.rrect(RectF::new(body.r() - 7.0, ty, 3.5, thumb_h), 1.75, alpha(t.muted, 0.32));
            }
        });

        scroll_anim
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
        let s = ui.anim(key, *on as u32 as f32, 120.0);
        let h = ui.anim(key ^ 99, hot as u32 as f32, 80.0);
        let sw = RectF::new(r.r() - 40.0, r.cy() - 11.0, 40.0, 22.0);
        let track_off = if t.dark { rgb(0x32323a) } else { rgb(0xd4d4d8) };
        let track_on = t.accent;
        c.rrect(sw, 11.0, mix(track_on, track_off, s));
        c.circle((sw.x + 11.0 + 18.0 * s, sw.cy()), 8.0 + 0.4 * h, rgb(0xffffff));
        click
    }

    fn row(&mut self, ui: &mut Ui, c: &Canvas, r: RectF, body: RectF, row: &Row, i: usize) {
        let t = self.theme;
        let help = self.help(row);
        let text = RectF::new(r.x, r.y, (r.w - FIELD - 18.0).max(80.0), r.h);
        if help.is_empty() {
            c.text(&tr(row.title), text, &ui_font(13.5), t.ink, Align::Left);
        } else {
            c.text(&tr(row.title), RectF::new(text.x, r.y + 11.0, text.w, 19.0), &ui_font(13.5), t.ink, Align::Left);
            c.text(&help, RectF::new(text.x, r.y + 33.0, text.w, 17.0), &ui_font(12.0), if matches!(row.kind, Kind::Keys(_)) { warn(&t) } else { t.muted }, Align::Left);
        }
        let f = RectF::new(r.r() - FIELD, r.cy() - 16.0, FIELD, 32.0);
        let k = key(self.tab, i);
        let ctrl_bg = if t.dark { rgb(0x232329) } else { rgb(0xffffff) };
        let ctrl_bd = if t.dark { rgb(0x33333c) } else { rgb(0xdadadf) };
        match &row.kind {
            Kind::Section | Kind::Appearance | Kind::Look => {}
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
                c.frame(f.inset(0.5), 6.5, 1.0, ctrl_bd);
                if let Some(n) = ui.select(c, f, &t, &k, "", items, *cur, body) {
                    set(self, n);
                }
            }
            Kind::Text(g) => {
                c.rrect(f, 7.0, ctrl_bg);
                ui.field(c, f, &t, id(&k), g(&mut self.cfg), "");
                c.frame(f.inset(0.5), 6.5, 1.0, ctrl_bd);
            }
            Kind::Name => {
                let p = std::path::PathBuf::from(&self.cfg.filename_template);
                let ext = p.extension().map_or("png".into(), |e| e.to_string_lossy().to_string());
                let mut s = p.with_extension("").to_string_lossy().to_string();
                c.rrect(f, 7.0, ctrl_bg);
                if ui.field(c, f, &t, id(&k), &mut s, "") && !s.trim().is_empty() {
                    self.cfg.filename_template = format!("{}.{ext}", s.trim());
                }
                c.frame(f.inset(0.5), 6.5, 1.0, ctrl_bd);
            }
            Kind::Folder(g) => {
                let fld = RectF::new(f.x, f.y, f.w - 38.0, f.h);
                c.rrect(fld, 7.0, ctrl_bg);
                ui.field(c, fld, &t, id(&k), g(&mut self.cfg), "");
                c.frame(fld.inset(0.5), 6.5, 1.0, ctrl_bd);
                let br = RectF::new(f.r() - 32.0, f.y, 32.0, f.h);
                c.rrect(br, 7.0, ctrl_bg);
                c.frame(br.inset(0.5), 6.5, 1.0, ctrl_bd);
                if ui.icon(c, br, &t, "folder_open", 0.0, false, true, &tr("Choose")) {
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
                // Recordly-style quiet raised keycap button
                let on = self.listening == Some(i);
                let ks = g(&mut self.cfg.hotkeys).clone();
                let words = if on { tr("Press keys...") } else if ks.is_empty() { tr("None") } else { ks };
                let kw = (c.gpu.measure(&words, &ui_medium(12.5)).0 + 28.0).clamp(92.0, FIELD);
                let kf = RectF::new(r.r() - kw, r.cy() - 15.0, kw, 30.0);
                // Tactile 1px bottom contact edge
                c.rrect(kf.offset(0.0, 1.0), 7.0, alpha(rgb(0x000000), if t.dark { 0.35 } else { 0.09 }));
                c.rrect(kf, 7.0, if on { alpha(t.accent, 0.14) } else { ctrl_bg });
                c.frame(kf.inset(0.5), 6.5, 1.0, if on { t.accent } else { ctrl_bd });
                if ui.button(c, kf, &t, &words, false, true) {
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
                let bf = RectF::new(r.r() - 96.0, f.y, 96.0, f.h);
                c.rrect(bf.offset(0.0, 1.0), 7.0, alpha(rgb(0x000000), if t.dark { 0.30 } else { 0.07 }));
                c.rrect(bf, 7.0, ctrl_bg);
                c.frame(bf.inset(0.5), 6.5, 1.0, ctrl_bd);
                if ui.button(c, bf, &t, &tr(name), false, true) {
                    defer(*act);
                }
            }
        }
    }

    /// Recordly-style 3-card visual Appearance picker (Light, Dark, System with split preview).
    fn appearance_picker(&mut self, ui: &mut Ui, c: &Canvas, r: RectF) {
        let t = self.theme;
        c.text(&tr("Appearance"), RectF::new(r.x + 2.0, r.y, r.w, 18.0), &ui_bold(12.5), t.muted, Align::Left);
        let gap = 14.0;
        let cw = ((r.w - 2.0 * gap) / 3.0).min(198.0);
        let ch = 96.0;
        let items = [(AppTheme::Light, "Light"), (AppTheme::Dark, "Dark"), (AppTheme::System, "System")];

        let draw_mini_window = |c: &Canvas, area: RectF, dark: bool| {
            let bg = if dark { rgb(0x141416) } else { rgb(0xf4f4f6) };
            let win = if dark { rgb(0x202025) } else { rgb(0xffffff) };
            let chrome = if dark { rgb(0x2b2b32) } else { rgb(0xebebf0) };
            let line = if dark { rgb(0x3a3a44) } else { rgb(0xd4d4dc) };
            c.fill(area, bg);
            let w = RectF::new(area.x + 14.0, area.y + 14.0, area.w - 14.0, area.h - 14.0);
            c.rrect(w, 6.0, win);
            c.frame(w.inset(0.5), 5.5, 1.0, alpha(line, 0.9));
            c.fill(RectF::new(w.x + 1.0, w.y + 1.0, w.w - 2.0, 14.0), chrome);
            for d in 0..3 {
                c.circle((w.x + 8.0 + d as f32 * 5.5, w.y + 8.0), 1.6, alpha(line, 1.0));
            }
            // Minimal sidebar + content bars
            c.fill(RectF::new(w.x + 1.0, w.y + 15.0, 32.0, w.h - 16.0), alpha(chrome, 0.55));
            c.rrect(RectF::new(w.x + 42.0, w.y + 24.0, (w.w - 56.0).max(16.0), 8.0), 3.0, alpha(line, 0.85));
            c.rrect(RectF::new(w.x + 42.0, w.y + 38.0, (w.w - 76.0).max(12.0), 6.0), 3.0, alpha(line, 0.55));
            c.rrect(RectF::new(w.x + 42.0, w.y + 50.0, (w.w - 64.0).max(14.0), 18.0), 4.0, alpha(chrome, 0.9));
        };

        for (i, (mode, label)) in items.into_iter().enumerate() {
            let b = RectF::new(r.x + i as f32 * (cw + gap), r.y + 26.0, cw, ch);
            let on = self.cfg.theme == mode;
            let k = id(("theme_card", i));
            let (hot, _, click) = ui.behave(k, RectF::new(b.x, b.y, b.w, b.h + 26.0), true);
            let h = ui.anim(k, hot as u32 as f32, 80.0);

            let clip = c.rrect_geometry(b, 10.0);
            c.layer(1.0, Some(&clip), || match mode {
                AppTheme::Light => draw_mini_window(c, b, false),
                AppTheme::Dark => draw_mini_window(c, b, true),
                AppTheme::System => {
                    c.clip(RectF::new(b.x, b.y, b.w * 0.5, b.h), || draw_mini_window(c, b, false));
                    c.clip(RectF::new(b.cx(), b.y, b.w * 0.5, b.h), || draw_mini_window(c, b, true));
                    c.fill(RectF::new(b.cx() - 0.5, b.y, 1.0, b.h), alpha(rgb(0x888890), 0.5));
                }
            });
            let bd_col = if on { t.accent } else { mix(t.ink, t.border, h * 0.35) };
            c.frame(b.inset(0.75), 9.25, if on { 1.8 } else { 1.0 }, bd_col);

            if on {
                let br = (b.r() - 13.0, b.b() - 13.0);
                c.circle(br, 7.5, t.accent);
                c.icon("check", RectF::new(br.0 - 5.0, br.1 - 5.0, 10.0, 10.0), 10.0, 0.0, rgb(0xffffff));
            }

            let lbl_font = if on { ui_medium(13.0) } else { ui_font(13.0) };
            c.text(&tr(label), RectF::new(b.x, b.b() + 6.0, b.w, 18.0), &lbl_font, if on { t.ink } else { t.muted }, Align::Center);
            if click {
                self.cfg.theme = mode;
            }
        }
    }

    /// Clean Window Capture visual picker (calm flat cards, zero jumpy lift).
    fn look(&mut self, ui: &mut Ui, c: &Canvas, r: RectF) {
        let t = self.theme;
        c.text(&tr("Window capture"), RectF::new(r.x + 2.0, r.y, r.w, 18.0), &ui_bold(12.5), t.muted, Align::Left);
        let w = ((r.w - 16.0) / 2.0).min(248.0);
        for (i, (name, sub)) in [("With space", "Keep drop shadow and margin"), ("App only", "Pure window with round corners")].into_iter().enumerate() {
            let b = RectF::new(r.x + i as f32 * (w + 16.0), r.y + 26.0, w, 102.0);
            let only = i == 1;
            let on = self.cfg.window_only == only;
            let k = id(("look", i));
            let (hot, _, click) = ui.behave(k, RectF::new(b.x, b.y, b.w, b.h + 40.0), true);
            let h = ui.anim(k, hot as u32 as f32, 80.0);

            let card_bg = if t.dark { mix(rgb(0x232328), rgb(0x1b1b1f), h) } else { mix(rgb(0xf0f0f3), rgb(0xf8f8fa), h) };
            c.rrect(b, 10.0, card_bg);
            c.frame(b.inset(0.75), 9.25, if on { 1.6 } else { 1.0 }, if on { t.accent } else { t.border });

            let shot = RectF::new(b.cx() - 64.0, b.cy() - 35.0, 128.0, 70.0);
            let app = if only { shot } else { shot.inset(11.0) };
            let rad = 6.0;
            if !only {
                c.rrect(shot, 6.0, if t.dark { rgb(0x0d0d10) } else { rgb(0xe4e4e7) });
            }
            c.rrect(app, rad, if t.dark { rgb(0x2e2e35) } else { rgb(0xffffff) });
            c.frame(app.inset(0.5), rad - 0.5, 1.0, alpha(t.ink, 0.16));
            c.clip(RectF::new(app.x, app.y + 13.0, app.w, app.h), || {
                c.rrect(app, rad, if t.dark { rgb(0x3a3a42) } else { rgb(0xf4f4f5) });
            });
            for d in 0..3 {
                c.circle((app.x + 8.0 + d as f32 * 6.5, app.y + 6.5), 1.8, alpha(t.muted, 0.7));
            }

            if on {
                let br = (b.r() - 14.0, b.y + 14.0);
                c.circle(br, 7.5, t.accent);
                c.icon("check", RectF::new(br.0 - 5.0, br.1 - 5.0, 10.0, 10.0), 10.0, 0.0, rgb(0xffffff));
            }

            let name_font = if on { ui_medium(13.0) } else { ui_font(13.0) };
            c.text(&tr(name), RectF::new(b.x, b.b() + 8.0, b.w, 18.0), &name_font, if on { t.ink } else { t.muted }, Align::Left);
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
                set_app_theme(self.cfg.theme);
                set_ui_font(&self.cfg.ui_font);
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
        p.1 < DRAG_H && !self.close_rect.has(p)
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
            if let Some(g) = got.flatten() {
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
    let mut s = String::new();
    for (n, on) in mods {
        if on {
            s += n;
            s.push('+');
        }
    }
    s += &name;
    Some(Some(s))
}
fn heard_all(keys: String) {
    with_view(|v| {
        let Some(i) = v.listening.take() else { return };
        if let Some(Row { kind: Kind::Keys(g), .. }) = v.rows().get(i) {
            let before = v.cfg.clone();
            *g(&mut v.cfg.hotkeys) = keys;
            v.store(&before);
        }
    });
}

fn import_google_json() {
    let h = OPEN.with_borrow(|o| o.as_ref().and_then(|o| o.0.upgrade()).map(|w| w.hwnd).unwrap_or_default());
    let Some(p) = output::ask_file_filter(h, "Google OAuth JSON", "*.json") else { return };
    match crate::upload::import_google_client_json(&p) {
        Ok((id, secret)) => with_view(|v| {
            let before = v.cfg.clone();
            v.cfg.upload_google_client_id = id;
            v.cfg.upload_google_client_secret = secret;
            v.store(&before);
            v.error.clear();
            output::toast(&tr("Google OAuth imported"), &tr("Click Sign in to authorize Drive and YouTube"), None);
        }),
        Err(e) => with_view(|v| v.error = format!("{e:#}")),
    }
}

fn google_sign_in() {
    let cfg = Config::load().unwrap_or_default();
    std::thread::spawn(move || {
        match crate::upload::sign_in_google(&cfg) {
            Ok(()) => {
                output::toast(&tr("Google signed in"), &tr("1-click Drive and YouTube uploads are ready"), None);
                Remote::new().run(|| with_view(|v| v.error.clear()));
            }
            Err(e) => {
                let msg = format!("{e:#}");
                Remote::new().run(move || with_view(|v| v.error = msg));
            }
        }
    });
}

fn google_sign_out() {
    crate::upload::google_sign_out();
    with_view(|v| v.error.clear());
}
