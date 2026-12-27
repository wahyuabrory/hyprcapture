//! Settings from %APPDATA%\hyprcapture\config.toml. Keys match plugin.hyprcapture in the original.
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::*;
use windows::core::GUID;

macro_rules! choice {
    ($name:ident { $($v:ident = $s:literal),* $(,)? } default $d:ident) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
        pub enum $name { $(#[serde(rename = $s)] $v),* }
        #[allow(dead_code)]
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$v),*];
            pub fn key(self) -> &'static str { match self { $($name::$v => $s),* } }
            pub fn parse(s: &str) -> Option<Self> { Self::ALL.iter().copied().find(|v| v.key() == s) }
            pub fn index(self) -> usize { Self::ALL.iter().position(|v| *v == self).unwrap() }
        }
        impl Default for $name { fn default() -> Self { $name::$d } }
    };
}
choice!(Mode { Region = "region", Fullscreen = "fullscreen", Window = "window" } default Region);
choice!(FullScope { All = "all", Current = "current", PerMonitor = "per-monitor" } default All);
choice!(OverlayScope { Fix = "fix", Focus = "focus", All = "all" } default Fix);
choice!(WindowBg { FollowSystem = "follow-system", White = "white", Black = "black", Real = "real", Transparent = "transparent" } default FollowSystem);
choice!(Decoration { Keep = "keep", Remove = "remove" } default Keep);
choice!(WheelScope { Workspace = "workspace", UnderCursor = "under-cursor" } default Workspace);
choice!(Dynamic { Sdr = "sdr", Hdr = "hdr" } default Sdr);
choice!(HdrShare { Heic = "heic", Sdr = "sdr" } default Heic);
choice!(Format { Mp4 = "mp4", Mov = "mov", Webm = "webm", Mkv = "mkv", Gif = "gif", Apng = "apng", Webp = "webp" } default Mp4);
choice!(Codec { Auto = "auto", H264 = "h264", H265 = "h265", Av1 = "av1", Vp9 = "vp9", Ffv1 = "ffv1" } default Auto);
choice!(Sound { Off = "off", System = "system", Microphone = "microphone", Mix = "mix" } default Off);
choice!(MixPreset { Manual = "manual", AutoBalance = "auto-balance", VoicePriority = "voice-priority" } default VoicePriority);
choice!(Backend { Auto = "auto", Compositor = "compositor", Visible = "visible" } default Auto);
choice!(OcrMode { Off = "off", Capture = "capture", TextLayer = "text_layer", Both = "both" } default Both);
choice!(OcrEngine { Windows = "windows", Tesseract = "tesseract", Paddle = "paddleocr", Command = "command" } default Windows);
choice!(OcrOutput { Text = "text", Json = "json" } default Text);
choice!(Corner { TopLeft = "top_left", TopRight = "top_right", BottomLeft = "bottom_left", BottomRight = "bottom_right" } default BottomRight);
choice!(CameraShape { Circle = "circle", Rounded = "rounded", Phone = "phone" } default Circle);
choice!(YoutubePrivacy { Unlisted = "unlisted", Private = "private", Public = "public" } default Unlisted);
choice!(AppTheme { System = "system", Light = "light", Dark = "dark" } default System);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Hotkeys {
    pub editor: String,
    pub open: String,
    pub region: String,
    pub window: String,
    pub fullscreen: String,
    pub record: String,
    pub record_gif: String,
    pub ocr: String,
    pub scroll: String,
    pub edit_clipboard: String,
}
impl Default for Hotkeys {
    fn default() -> Self {
        Self {
            editor: "PrintScreen".into(),
            open: String::new(),
            region: String::new(),
            window: "Alt+PrintScreen".into(),
            fullscreen: "Ctrl+PrintScreen".into(),
            record: "Alt+Shift+E".into(),
            record_gif: "Win+Shift+G".into(),
            ocr: "Win+Shift+,".into(),
            scroll: "Ctrl+Shift+PrintScreen".into(),
            edit_clipboard: String::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub default_mode: Mode,
    pub fullscreen_scope: FullScope,
    pub overlay_scope: OverlayScope,
    pub window_background: WindowBg,
    pub window_border: Decoration,
    pub window_shadow: Decoration,
    /// Only the app: no space, shadow, border or round corners.
    pub window_only: bool,
    pub include_cursor: bool,
    pub language: String,
    pub theme: AppTheme,
    pub ui_font: String,
    pub remember_settings: bool,
    pub confirm_before_capture: bool,
    pub fusion_mode: bool,
    pub selection_guides: bool,
    pub capture_fullscreen_clients_as_monitor: bool,
    pub dynamic_window_metadata: bool,
    pub window_wheel_scroll: bool,
    pub window_wheel_scope: WheelScope,
    pub scroll_auto: bool,

    pub save: bool,
    pub clipboard: bool,
    pub show_thumbnail: bool,
    pub screenshot_notification: bool,
    pub save_dir: String,
    pub filename_template: String,
    pub notification_title_template: String,
    pub notification_body_template: String,
    pub screenshot_mode: Dynamic,
    pub show_hdr_control: bool,
    pub hdr_save_sdr: bool,
    pub hdr_drag_format: HdrShare,
    pub hdr_clipboard_format: HdrShare,

    pub ffmpeg: String,
    pub record_save_dir: String,
    pub record_filename_template: String,
    pub record_format: Format,
    pub record_transparent_format: Format,
    pub record_fps: u32,
    pub record_fps_options: String,
    pub record_codec: Codec,
    pub record_transparent_codec: Codec,
    pub record_solid_alpha: bool,
    pub record_preset: String,
    pub record_window_backend: Backend,
    pub record_max_seconds: u32,
    pub record_countdown_seconds: u32,
    pub record_audio: Sound,
    pub record_audio_mix: MixPreset,
    pub record_audio_system_gain: i32,
    pub record_audio_mic_gain: i32,
    pub record_audio_output: String,
    pub record_audio_input: String,
    /// -1 automatic, 0 off, 1 on.
    pub record_audio_echo_cancellation: i32,
    pub record_camera: String,
    pub record_camera_shape: CameraShape,
    pub record_camera_size: u32,
    pub record_camera_mirror: bool,
    pub record_track_clicks: bool,

    pub upload_google_client_id: String,
    pub upload_google_client_secret: String,
    pub upload_drive_public: bool,
    pub upload_youtube_privacy: YoutubePrivacy,
    pub upload_s3_endpoint: String,
    pub upload_s3_bucket: String,
    pub upload_s3_region: String,
    pub upload_s3_access_key: String,
    pub upload_s3_secret_key: String,
    pub upload_s3_public_url: String,
    pub upload_custom_command: String,

    pub caption_api_url: String,
    pub caption_api_key: String,
    pub caption_model: String,

    pub thumbnail_timeout_ms: u32,
    pub thumbnail_monitor: String,
    pub thumbnail_max_width: u32,
    pub thumbnail_max_height: u32,
    pub thumbnail_position: Corner,
    pub thumbnail_margin: u32,
    pub thumbnail_rounding: u32,
    pub thumbnail_opacity: u32,
    pub thumbnail_border_size: u32,
    pub thumbnail_border_color: String,
    pub thumbnail_animation: bool,

    pub watermark: String,
    pub watermark_position: String,
    pub watermark_width: String,
    pub watermark_offset: String,

    pub ocr_mode: OcrMode,
    pub ocr_engine: OcrEngine,
    pub ocr_languages: String,
    pub ocr_command: String,
    pub ocr_output: OcrOutput,
    pub ocr_api_url: String,
    pub ocr_api_key: String,
    pub ocr_timeout: u32,

    pub hotkeys: Hotkeys,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            default_mode: Mode::Region,
            fullscreen_scope: FullScope::All,
            overlay_scope: OverlayScope::Fix,
            window_background: WindowBg::FollowSystem,
            window_border: Decoration::Keep,
            window_shadow: Decoration::Keep,
            window_only: false,
            include_cursor: false,
            language: "auto".into(),
            theme: AppTheme::System,
            ui_font: crate::gfx::UI_FONT.into(),
            remember_settings: false,
            confirm_before_capture: false,
            fusion_mode: true,
            selection_guides: true,
            capture_fullscreen_clients_as_monitor: false,
            dynamic_window_metadata: true,
            window_wheel_scroll: true,
            window_wheel_scope: WheelScope::Workspace,
            scroll_auto: true,
            save: true,
            clipboard: true,
            show_thumbnail: true,
            screenshot_notification: false,
            save_dir: "$PICTURES/Screenshots".into(),
            filename_template: "Screenshot-%Y-%m-%d-%H%M%S.png".into(),
            notification_title_template: "Screenshot captured".into(),
            notification_body_template: "Saved {filename} ({window_title})".into(),
            screenshot_mode: Dynamic::Sdr,
            show_hdr_control: true,
            hdr_save_sdr: false,
            hdr_drag_format: HdrShare::Heic,
            hdr_clipboard_format: HdrShare::Heic,
            ffmpeg: String::new(),
            record_save_dir: "$VIDEOS/Screenrecords".into(),
            record_filename_template: "Recording-%Y-%m-%d-%H%M%S.mp4".into(),
            record_format: Format::Mp4,
            record_transparent_format: Format::Webm,
            record_fps: 30,
            record_fps_options: "15 24 30 60".into(),
            record_codec: Codec::Auto,
            record_transparent_codec: Codec::Auto,
            record_solid_alpha: false,
            record_preset: "veryfast".into(),
            record_window_backend: Backend::Auto,
            record_max_seconds: 0,
            record_countdown_seconds: 0,
            record_audio: Sound::Off,
            record_audio_mix: MixPreset::VoicePriority,
            record_audio_system_gain: 0,
            record_audio_mic_gain: 0,
            record_audio_output: "auto".into(),
            record_audio_input: "default".into(),
            record_audio_echo_cancellation: -1,
            record_camera: "off".into(),
            record_camera_shape: CameraShape::Circle,
            record_camera_size: 180,
            record_camera_mirror: true,
            record_track_clicks: true,
            upload_google_client_id: String::new(),
            upload_google_client_secret: String::new(),
            upload_drive_public: true,
            upload_youtube_privacy: YoutubePrivacy::Unlisted,
            upload_s3_endpoint: String::new(),
            upload_s3_bucket: String::new(),
            upload_s3_region: "auto".into(),
            upload_s3_access_key: String::new(),
            upload_s3_secret_key: String::new(),
            upload_s3_public_url: String::new(),
            upload_custom_command: String::new(),
            caption_api_url: String::new(),
            caption_api_key: String::new(),
            caption_model: "whisper-1".into(),
            thumbnail_timeout_ms: 5000,
            thumbnail_monitor: "active".into(),
            thumbnail_max_width: 220,
            thumbnail_max_height: 150,
            thumbnail_position: Corner::BottomRight,
            thumbnail_margin: 24,
            thumbnail_rounding: 8,
            thumbnail_opacity: 100,
            thumbnail_border_size: 1,
            thumbnail_border_color: String::new(),
            thumbnail_animation: true,
            watermark: String::new(),
            watermark_position: "central".into(),
            watermark_width: "20%".into(),
            watermark_offset: "0 0".into(),
            ocr_mode: OcrMode::Both,
            ocr_engine: OcrEngine::Windows,
            ocr_languages: "eng".into(),
            ocr_command: String::new(),
            ocr_output: OcrOutput::Text,
            ocr_api_url: String::new(),
            ocr_api_key: String::new(),
            ocr_timeout: 30,
            hotkeys: Hotkeys::default(),
        }
    }
}

/// Set `key = value` in a section of a TOML text; "" is the part before the first section.
fn set_line(text: &str, section: &str, key: &str, value: &str) -> String {
    let new = format!("{key} = {value}");
    let mut out: Vec<String> = vec![];
    let (mut at, mut done) = (String::new(), false);
    for l in text.lines() {
        let s = l.trim();
        if s.starts_with('[') {
            if at == section && !done {
                // Before the empty line that ends the section.
                let n = out.iter().rposition(|l| !l.trim().is_empty()).map_or(0, |i| i + 1);
                out.insert(n, new.clone());
                done = true;
            }
            at = s.trim_matches(['[', ']']).trim().into();
        } else if at == section && !done && s.split('=').next().is_some_and(|k| k.trim() == key) {
            out.push(new.clone());
            done = true;
            continue;
        }
        out.push(l.into());
    }
    if !done {
        if at != section {
            out.push(format!("\n[{section}]"));
        }
        out.push(new);
    }
    out.join("\n") + "\n"
}
pub fn dir() -> PathBuf {
    PathBuf::from(std::env::var_os("APPDATA").unwrap_or_default()).join("hyprcapture")
}
pub fn path() -> PathBuf {
    dir().join("config.toml")
}
impl Config {
    /// The settings for a capture: the file, then the choices to remember.
    pub fn load() -> Result<Config> {
        let mut c = Self::read()?;
        if c.remember_settings {
            c.recall();
        }
        Ok(c)
    }
    /// Read the file, creating it with every default on the first start.
    pub fn read() -> Result<Config> {
        let p = path();
        if !p.exists() {
            std::fs::create_dir_all(dir())?;
            let head = "# HyprCapture settings. Changes apply to the next capture; hotkeys apply after Reload in the tray menu.\n\n";
            std::fs::write(&p, head.to_string() + &toml::to_string_pretty(&Config::default())?)?;
        }
        let text = std::fs::read_to_string(&p).with_context(|| format!("Cannot read {}", p.display()))?;
        let mut c: Config = toml::from_str(&text).with_context(|| format!("{} has an error", p.display()))?;
        c.record_fps = c.record_fps.clamp(1, 240);
        c.record_countdown_seconds = c.record_countdown_seconds.min(60);
        c.thumbnail_max_width = c.thumbnail_max_width.clamp(48, 1024);
        c.thumbnail_max_height = c.thumbnail_max_height.clamp(48, 1024);
        c.thumbnail_margin = c.thumbnail_margin.min(512);
        c.thumbnail_rounding = c.thumbnail_rounding.min(128);
        c.thumbnail_opacity = c.thumbnail_opacity.min(100);
        c.thumbnail_border_size = c.thumbnail_border_size.min(16);
        c.ocr_timeout = c.ocr_timeout.clamp(1, 86400);
        Ok(c)
    }
    /// Write the values that differ from `old`. All other lines stay as they are. True means a change.
    pub fn store(&self, old: &Config) -> Result<bool> {
        let (a, b) = (toml::Table::try_from(old)?, toml::Table::try_from(self)?);
        let mut edits = vec![];
        for (k, v) in &b {
            match (v, &a[k]) {
                (toml::Value::Table(v), toml::Value::Table(o)) => edits.extend(v.iter().filter(|(n, v)| o[*n] != **v).map(|(n, v)| (k.as_str(), n, v))),
                (v, o) if v != o => edits.push(("", k, v)),
                _ => {}
            }
        }
        if edits.is_empty() {
            return Ok(false);
        }
        let p = path();
        let mut text = std::fs::read_to_string(&p).with_context(|| format!("Cannot read {}", p.display()))?;
        for (section, k, v) in &edits {
            text = set_line(&text, section, k, &v.to_string());
        }
        // Never replace the file with one that does not load.
        toml::from_str::<Config>(&text).with_context(|| format!("{} has an error", p.display()))?;
        std::fs::write(&p, text).with_context(|| format!("Cannot write {}", p.display()))?;
        // A new value wins over the remembered one.
        let last = dir().join("last-settings.json");
        if let Some(mut m) = std::fs::read_to_string(&last).ok().and_then(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&s).ok()) {
            edits.iter().for_each(|e| drop(m.remove(e.1)));
            std::fs::write(&last, serde_json::Value::Object(m).to_string())?;
        }
        Ok(true)
    }
    pub fn fps_options(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.record_fps_options.split([' ', ',', ';']).filter_map(|s| s.parse().ok()).filter(|n| (1..=240).contains(n)).collect();
        v.push(self.record_fps);
        v.sort();
        v.dedup();
        v
    }
    /// Store the drop-down choices only, as the original does.
    pub fn remember(&self) {
        let v = serde_json::json!({
            "fullscreen_scope": self.fullscreen_scope, "window_background": self.window_background, "window_only": self.window_only, "record_format": self.record_format,
            "record_codec": self.record_codec, "record_fps": self.record_fps, "record_max_seconds": self.record_max_seconds,
            "record_window_backend": self.record_window_backend, "record_audio": self.record_audio, "record_audio_mix": self.record_audio_mix,
            "record_audio_output": self.record_audio_output, "record_audio_input": self.record_audio_input,
        });
        if let Err(e) = std::fs::write(dir().join("last-settings.json"), v.to_string()) {
            crate::log(&format!("cannot remember settings: {e}"));
        }
    }
    fn recall(&mut self) {
        let Ok(s) = std::fs::read_to_string(dir().join("last-settings.json")) else { return };
        let merged = (|| {
            let mut all = serde_json::to_value(&*self)?;
            let last: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&s)?;
            for (k, v) in last {
                all[k] = v;
            }
            serde_json::from_value(all)
        })();
        match merged {
            Ok(c) => *self = c,
            Err(e) => crate::log(&format!("ignored last-settings.json: {e}")),
        }
    }
}

pub fn known(id: &GUID) -> PathBuf {
    unsafe {
        match SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) {
            Ok(p) => {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0.cast()));
                PathBuf::from(s)
            }
            Err(_) => PathBuf::from(std::env::var_os("USERPROFILE").unwrap_or_default()),
        }
    }
}
/// Expand ~, $PICTURES, $VIDEOS and %NAME%.
pub fn expand(p: &str) -> PathBuf {
    let mut s = p.to_string();
    for (k, id) in [("$XDG_PICTURES_DIR", FOLDERID_Pictures), ("$XDG_VIDEOS_DIR", FOLDERID_Videos), ("$PICTURES", FOLDERID_Pictures), ("$VIDEOS", FOLDERID_Videos)] {
        if s.contains(k) {
            s = s.replace(k, &known(&id).to_string_lossy());
        }
    }
    if let Some(r) = s.strip_prefix('~') {
        s = std::env::var("USERPROFILE").unwrap_or_default() + r;
    }
    let mut out = String::new();
    let mut parts = s.split('%');
    out += parts.next().unwrap_or("");
    while let Some(name) = parts.next() {
        match (std::env::var(name), parts.next()) {
            (Ok(v), Some(rest)) => out += &(v + rest),
            (_, rest) => out += &format!("%{name}{}", rest.map(|r| format!("%{r}")).unwrap_or_default()),
        }
    }
    PathBuf::from(out.replace('/', "\\"))
}

#[derive(Clone, Default, Debug)]
pub struct Meta {
    pub class: String,
    pub title: String,
}
fn sanitize(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).take(80).collect();
    let s = s.trim_matches([' ', '.']).to_string();
    if s.is_empty() { "unknown".into() } else { s }
}
pub fn strftime(t: &str) -> String {
    let n = unsafe { GetLocalTime() };
    const D: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const M: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let (day, mon) = (D[n.wDayOfWeek as usize % 7], M[(n.wMonth as usize + 11) % 12]);
    let h12 = (n.wHour + 11) % 12 + 1;
    let mut out = String::new();
    let mut it = t.chars();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        out += &match it.next() {
            Some('Y') => format!("{:04}", n.wYear),
            Some('y') => format!("{:02}", n.wYear % 100),
            Some('m') => format!("{:02}", n.wMonth),
            Some('d') => format!("{:02}", n.wDay),
            Some('H') => format!("{:02}", n.wHour),
            Some('I') => format!("{h12:02}"),
            Some('M') => format!("{:02}", n.wMinute),
            Some('S') => format!("{:02}", n.wSecond),
            Some('p') => if n.wHour < 12 { "AM" } else { "PM" }.into(),
            Some('F') => format!("{:04}-{:02}-{:02}", n.wYear, n.wMonth, n.wDay),
            Some('T') => format!("{:02}:{:02}:{:02}", n.wHour, n.wMinute, n.wSecond),
            Some('w') => n.wDayOfWeek.to_string(),
            Some('A') => day.into(),
            Some('a') => day[..3].into(),
            Some('B') => mon.into(),
            Some('b') => mon[..3].into(),
            Some('%') => "%".into(),
            Some(o) => format!("%{o}"),
            None => "%".into(),
        };
    }
    out
}
/// A path that does not exist yet.
pub fn output_path(dir: &str, template: &str, ext: &str, meta: &Meta) -> PathBuf {
    let name = strftime(template).replace("{window_class}", &sanitize(&meta.class)).replace("{window_title}", &sanitize(&meta.title));
    let name = sanitize_name(&name);
    let stem = name.rsplit_once('.').map_or(name.as_str(), |x| x.0).to_string();
    let dir = expand(dir);
    let mut p = dir.join(format!("{stem}.{ext}"));
    let mut i = 2;
    while p.exists() {
        p = dir.join(format!("{stem}-{i}.{ext}"));
        i += 1;
    }
    p
}
fn sanitize_name(s: &str) -> String {
    s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c }).collect()
}
pub fn notify_text(t: &str, mode: Mode, meta: &Meta, path: &std::path::Path) -> String {
    let or = |s: &str| if s.is_empty() { "unknown".to_string() } else { s.to_string() };
    strftime(t)
        .replace("{mode}", mode.key())
        .replace("{window_class}", &or(&meta.class))
        .replace("{window_title}", &or(&meta.title))
        .replace("{filename}", &path.file_name().unwrap_or_default().to_string_lossy())
        .replace("{path}", &path.to_string_lossy())
}
