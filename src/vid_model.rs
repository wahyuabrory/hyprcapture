//! Advanced video editor model, waveform & silence detection, SRT/auto-captioning,
//! unified Direct2D GPU frame compositor, and low-resource hardware-accelerated export.
use crate::ann::Cache;
use crate::camera::{CamMeta, ClickEvent, CursorKind, CursorSample};
use crate::config::{CameraShape, Codec, Config, Format};
use crate::doc::Backdrop;
use crate::gfx::*;
use crate::img::{Image, Rect};
use crate::record;
use anyhow::{Context, Result, bail};
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use windows_numerics::Matrix3x2;

const BELOW_NORMAL: u32 = 0x0000_4000;
const SHORTEST: f64 = 0.1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CamLayout {
    Bubble,
    SideBySide,
    Hidden,
}
impl CamLayout {
    pub const ALL: [Self; 3] = [Self::Bubble, Self::SideBySide, Self::Hidden];
    pub fn label(self) -> &'static str {
        match self {
            Self::Bubble => "Bubble",
            Self::SideBySide => "Side by side",
            Self::Hidden => "Hidden",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ResPreset {
    Original,
    P1080,
    P720,
    Half,
}
impl ResPreset {
    pub const ALL: [Self; 4] = [Self::Original, Self::P1080, Self::P720, Self::Half];
    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::P1080 => "1080p",
            Self::P720 => "720p",
            Self::Half => "50%",
        }
    }
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&v| v == self).unwrap_or(0)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FpsPreset {
    Original,
    Fps60,
    Fps30,
    Fps15,
}
impl FpsPreset {
    pub const ALL: [Self; 4] = [Self::Original, Self::Fps60, Self::Fps30, Self::Fps15];
    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::Fps60 => "60 fps",
            Self::Fps30 => "30 fps",
            Self::Fps15 => "15 fps",
        }
    }
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&v| v == self).unwrap_or(0)
    }
    pub fn value(self, src: f64) -> f64 {
        match self {
            Self::Original => src,
            Self::Fps60 => src.min(60.0),
            Self::Fps30 => src.min(30.0),
            Self::Fps15 => src.min(15.0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum QualityPreset {
    High,
    Balanced,
    Small,
}
impl QualityPreset {
    pub const ALL: [Self; 3] = [Self::High, Self::Balanced, Self::Small];
    pub fn label(self) -> &'static str {
        match self {
            Self::High => "High",
            Self::Balanced => "Balanced",
            Self::Small => "Small file",
        }
    }
    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&v| v == self).unwrap_or(1)
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Segment {
    pub from: f64,
    pub to: f64,
    pub speed: f64,
    pub cut: bool,
    pub cam: CamLayout,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ZoomStyle {
    Smooth,
    Snappy,
    Cinematic,
}
impl ZoomStyle {
    pub const ALL: [Self; 3] = [Self::Smooth, Self::Snappy, Self::Cinematic];
    pub fn label(self) -> &'static str {
        match self {
            Self::Smooth => "Smooth",
            Self::Snappy => "Snappy",
            Self::Cinematic => "Cinematic",
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct ZoomKey {
    pub from: f64,
    pub to: f64,
    pub cx: f32,
    pub cy: f32,
    pub scale: f32,
}

#[derive(Clone, PartialEq, Debug)]
pub enum OverlayKind {
    Blur,
    Redact,
    Highlight,
    Arrow,
    Text(String),
}

#[derive(Clone, PartialEq, Debug)]
pub struct Overlay {
    pub kind: OverlayKind,
    /// Normalized `[x, y, w, h]` in 0..1 (for Arrow: `[x0, y0, x1, y1]`).
    pub rect: [f32; 4],
    pub from: f64,
    pub to: f64,
    pub whole: bool,
    pub color: u32,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Caption {
    pub from: f64,
    pub to: f64,
    pub text: String,
}

#[derive(Clone, PartialEq, Debug)]
pub struct CamTrack {
    pub path: Option<PathBuf>,
    pub enabled: bool,
    pub meta: CamMeta,
}
impl Default for CamTrack {
    fn default() -> Self {
        Self { path: None, enabled: false, meta: CamMeta::default() }
    }
}

#[derive(Clone, PartialEq)]
pub struct Edit {
    pub from: f64,
    pub to: f64,
    pub segments: Vec<Segment>,
    pub zooms: Vec<ZoomKey>,
    pub zoom_style: ZoomStyle,
    pub motion_blur: f32,
    pub show_clicks: bool,
    pub cursor_smooth: bool,
    pub cursor_scale: f32,
    /// Recordly-style zoom compensation exponent (0 = fixed screen size, 0.45 = balanced, 1.0 = scales 1:1 with zoom).
    pub cursor_zoom_scale: f32,
    pub cursor_sway: bool,
    pub cursor_idle_hide: bool,
    pub overlays: Vec<Overlay>,
    pub captions: Vec<Caption>,
    pub burn_captions: bool,
    /// Normalized crop `[x, y, w, h]` in 0..1.
    pub crop: [f32; 4],
    /// Quarter turns clockwise: 0..3.
    pub rotate: u8,
    pub flip_h: bool,
    pub flip_v: bool,
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub backdrop: Backdrop,
    pub cam: CamTrack,
    pub mute: bool,
    pub volume: f32,
    pub voice_enhance: bool,
    pub fade_in: f32,
    pub fade_out: f32,
    pub music: Option<PathBuf>,
    pub music_volume: f32,
    pub format: Format,
    pub resolution: ResPreset,
    pub fps_out: FpsPreset,
    pub quality: QualityPreset,
}

impl Edit {
    pub fn initial(length: f64, format: Format, cam_path: Option<PathBuf>, cam_meta: Option<CamMeta>) -> Self {
        let has_cam = cam_path.is_some();
        Self {
            from: 0.0,
            to: length,
            segments: vec![Segment { from: 0.0, to: length, speed: 1.0, cut: false, cam: CamLayout::Bubble }],
            zooms: vec![],
            zoom_style: ZoomStyle::Smooth,
            motion_blur: 0.45,
            show_clicks: true,
            cursor_smooth: false,
            cursor_scale: 1.45,
            cursor_zoom_scale: 0.45,
            cursor_sway: true,
            cursor_idle_hide: true,
            overlays: vec![],
            captions: vec![],
            burn_captions: true,
            crop: [0.0, 0.0, 1.0, 1.0],
            rotate: 0,
            flip_h: false,
            flip_v: false,
            brightness: 0.0,
            contrast: 1.0,
            saturation: 1.0,
            backdrop: Backdrop::default(),
            cam: CamTrack { path: cam_path, enabled: has_cam, meta: cam_meta.unwrap_or_default() },
            mute: false,
            volume: 1.0,
            voice_enhance: false,
            fade_in: 0.0,
            fade_out: 0.0,
            music: None,
            music_volume: 0.15,
            format,
            resolution: ResPreset::Original,
            fps_out: FpsPreset::Original,
            quality: QualityPreset::Balanced,
        }
    }

    pub fn is_cropped(&self) -> bool {
        self.crop[0] > 0.002 || self.crop[1] > 0.002 || self.crop[2] < 0.998 || self.crop[3] < 0.998
    }
    pub fn has_color_edit(&self) -> bool {
        self.brightness.abs() > 0.005 || (self.contrast - 1.0).abs() > 0.005 || (self.saturation - 1.0).abs() > 0.005
    }
    pub fn has_cam(&self) -> bool {
        self.cam.enabled && self.cam.path.as_ref().is_some_and(|p| p.is_file())
    }
    pub fn needs_gpu_export(&self) -> bool {
        self.backdrop.on
            || !self.zooms.is_empty()
            || !self.overlays.is_empty()
            || (self.burn_captions && !self.captions.is_empty())
            || self.has_cam()
            || self.is_cropped()
            || self.rotate != 0
            || self.flip_h
            || self.flip_v
            || self.has_color_edit()
    }

    /// Trimmed, non-cut segments inside `[from, to]`.
    pub fn active_segments(&self) -> Vec<Segment> {
        let mut out = vec![];
        for s in &self.segments {
            if s.cut {
                continue;
            }
            let a = s.from.max(self.from);
            let b = s.to.min(self.to);
            if b - a >= 0.03 {
                out.push(Segment { from: a, to: b, speed: s.speed, cut: false, cam: s.cam });
            }
        }
        if out.is_empty() {
            out.push(Segment { from: self.from, to: (self.to).max(self.from + SHORTEST), speed: 1.0, cut: false, cam: CamLayout::Bubble });
        }
        out
    }

    pub fn output_duration(&self) -> f64 {
        self.active_segments().iter().map(|s| (s.to - s.from) / s.speed.max(0.25)).sum::<f64>().max(SHORTEST)
    }

    pub fn segment_at(&self, t: f64) -> Option<(usize, &Segment)> {
        self.segments.iter().enumerate().find(|(_, s)| t >= s.from - 1e-4 && t <= s.to + 1e-4)
    }

    /// Find the next non-cut timestamp at or after `t` within `[from, to]`.
    pub fn next_active_time(&self, t: f64) -> Option<f64> {
        for s in self.active_segments() {
            if t < s.to - 0.01 {
                return Some(t.max(s.from));
            }
        }
        None
    }

    pub fn split_at(&mut self, t: f64) -> bool {
        let Some((idx, _)) = self.segment_at(t) else { return false };
        let s = self.segments[idx].clone();
        if t - s.from < SHORTEST || s.to - t < SHORTEST {
            return false;
        }
        self.segments[idx].to = t;
        self.segments.insert(idx + 1, Segment { from: t, to: s.to, speed: s.speed, cut: s.cut, cam: s.cam });
        true
    }

    pub fn toggle_cut(&mut self, idx: usize) -> bool {
        let Some(seg) = self.segments.get(idx) else { return false };
        if !seg.cut {
            // Keep at least one uncut segment inside trim range.
            let active_count = self.segments.iter().filter(|s| !s.cut && s.to > self.from + 0.05 && s.from < self.to - 0.05).count();
            if active_count <= 1 {
                return false;
            }
        }
        self.segments[idx].cut = !self.segments[idx].cut;
        true
    }

    /// Auto-cut silent pauses (`peak < thresh` for `>= min_dur` seconds) with 0.12s breathing room.
    pub fn apply_remove_silence(&mut self, peaks: &[f32], total_len: f64, thresh: f32, min_dur: f64) -> usize {
        if peaks.is_empty() || total_len <= 0.5 {
            return 0;
        }
        let bin_dur = total_len / peaks.len() as f64;
        let pad = 0.12;
        let mut silences = vec![];
        let mut run_start: Option<usize> = None;
        for (i, &p) in peaks.iter().enumerate() {
            if p < thresh {
                run_start.get_or_insert(i);
            } else if let Some(st) = run_start.take() {
                let a = st as f64 * bin_dur + pad;
                let b = i as f64 * bin_dur - pad;
                if b - a >= min_dur {
                    silences.push((a.max(self.from), b.min(self.to)));
                }
            }
        }
        if let Some(st) = run_start {
            let a = st as f64 * bin_dur + pad;
            let b = total_len - pad;
            if b - a >= min_dur {
                silences.push((a.max(self.from), b.min(self.to)));
            }
        }
        let mut added = 0;
        for (a, b) in silences {
            if b - a < min_dur {
                continue;
            }
            let _ = self.split_at(a);
            let _ = self.split_at(b);
            for seg in &mut self.segments {
                let mid = (seg.from + seg.to) * 0.5;
                if mid > a && mid < b && !seg.cut {
                    seg.cut = true;
                    added += 1;
                }
            }
        }
        // Never leave the entire video cut.
        if self.segments.iter().all(|s| s.cut) {
            if let Some(first) = self.segments.first_mut() {
                first.cut = false;
            }
        }
        added
    }

    /// Generate smooth Screen Studio-style zoom keyframes from recorded mouse clicks.
    pub fn apply_auto_zoom(&mut self, clicks: &[ClickEvent], total_len: f64) -> usize {
        if clicks.is_empty() {
            return 0;
        }
        let mut clusters: Vec<(f64, f64, f32, f32, usize)> = vec![];
        for c in clicks {
            if c.t < self.from || c.t > self.to {
                continue;
            }
            if let Some(last) = clusters.last_mut()
                && c.t - last.1 <= 1.8
                && (c.x - last.2).hypot(c.y - last.3) < 0.28
            {
                let n = last.4 as f32;
                last.1 = c.t;
                last.2 = (last.2 * n + c.x) / (n + 1.0);
                last.3 = (last.3 * n + c.y) / (n + 1.0);
                last.4 += 1;
            } else {
                clusters.push((c.t, c.t, c.x, c.y, 1));
            }
        }
        self.zooms.clear();
        for (a, b, cx, cy, _) in clusters {
            let from = (a - 0.45).max(self.from);
            let to = (b + 1.85).min(total_len).min(self.to);
            if to - from >= 0.7 {
                self.zooms.push(ZoomKey { from, to, cx: cx.clamp(0.08, 0.92), cy: cy.clamp(0.08, 0.92), scale: 1.75 });
            }
        }
        self.zooms.len()
    }

    /// Recordly-style smooth camera state `(scale, cx, cy)` at source time `t`
    /// using damped harmonic oscillator spring dynamics, asymmetric zoom-in/out easing,
    /// and smooth connected pans between nearby zoom blocks.
    pub fn zoom_at(&self, t: f64) -> (f32, f32, f32) {
        camera_state_at(&self.zooms, self.zoom_style, t)
    }

    pub fn active_caption_item(&self, t: f64) -> Option<&Caption> {
        if !self.burn_captions {
            return None;
        }
        self.captions.iter().find(|c| t >= c.from && t <= c.to && !c.text.trim().is_empty())
    }

    /// Compute final output dimensions (even numbers for H.264/VP9 compatibility).
    pub fn output_size(&self, src_w: i32, src_h: i32) -> (i32, i32) {
        let cw = (src_w as f32 * self.crop[2]).round().max(16.0) as i32;
        let ch = (src_h as f32 * self.crop[3]).round().max(16.0) as i32;
        let (rw, rh) = if self.rotate % 2 == 1 { (ch, cw) } else { (cw, ch) };
        let (bw, bh) = if self.backdrop.on {
            let (fw, fh, _) = self.backdrop.frame(rw as f32, rh as f32);
            (fw.round() as i32, fh.round() as i32)
        } else {
            (rw, rh)
        };
        let scale = match self.resolution {
            ResPreset::Original => 1.0,
            ResPreset::P1080 => (1080.0 / bh as f32).min(1920.0 / bw as f32).min(1.0),
            ResPreset::P720 => (720.0 / bh as f32).min(1280.0 / bw as f32).min(1.0),
            ResPreset::Half => 0.5,
        };
        let ow = ((bw as f32 * scale).round() as i32).max(16) & !1;
        let oh = ((bh as f32 * scale).round() as i32).max(16) & !1;
        (ow, oh)
    }
}

// ---- fast single-pass analyzers (low CPU/RAM) ----

/// Extract `bins` peak audio amplitudes in 0..1 using one fast low-rate mono decode.
pub fn extract_waveform(exe: &Path, path: &Path, bins: usize) -> Vec<f32> {
    let Ok(out) = Command::new(exe)
        .creation_flags(crate::ocr::NO_WINDOW | BELOW_NORMAL)
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", "4000", "-f", "s16le", "-"])
        .stdin(Stdio::null())
        .output()
    else {
        return vec![];
    };
    let samples = out.stdout.len() / 2;
    if samples < bins || bins == 0 {
        return vec![];
    }
    let step = samples / bins;
    let mut peaks = Vec::with_capacity(bins);
    for i in 0..bins {
        let a = i * step;
        let b = if i + 1 == bins { samples } else { (i + 1) * step };
        let mut mx = 0i32;
        for s in a..b {
            let v = i16::from_le_bytes([out.stdout[s * 2], out.stdout[s * 2 + 1]]) as i32;
            mx = mx.max(v.abs());
        }
        peaks.push((mx as f32 / 32768.0).clamp(0.0, 1.0));
    }
    peaks
}

/// Extract `count` evenly spaced timeline thumbnails in ONE single FFmpeg pass.
pub fn extract_filmstrip(exe: &Path, path: &Path, length: f64, count: usize, tw: i32, th: i32) -> Vec<Image> {
    if count == 0 || length <= 0.0 || tw <= 0 || th <= 0 {
        return vec![];
    }
    let rate = (count as f64 / length).max(0.01);
    let vf = format!("fps={rate:.5},scale={tw}:{th}:force_original_aspect_ratio=increase,crop={tw}:{th}");
    let Ok(mut child) = Command::new(exe)
        .creation_flags(crate::ocr::NO_WINDOW | BELOW_NORMAL)
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(path)
        .args(["-an", "-vf", &vf, "-frames:v", &count.to_string(), "-pix_fmt", "bgra", "-f", "rawvideo", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return vec![];
    };
    let Some(mut stdout) = child.stdout.take() else { return vec![] };
    let frame_len = tw as usize * th as usize * 4;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let mut buf = vec![0u8; frame_len];
        if stdout.read_exact(&mut buf).is_err() {
            break;
        }
        out.push(Image::new(tw, th, buf));
    }
    let _ = child.kill();
    let _ = child.wait();
    out
}

// ---- SRT import/export + Auto Caption (Whisper API -> Local Whisper CLI -> Windows Speech) ----

pub fn parse_srt(text: &str) -> Vec<Caption> {
    fn parse_ts(s: &str) -> Option<f64> {
        let s = s.trim().replace(',', ".");
        let parts: Vec<&str> = s.split(':').collect();
        if parts.len() != 3 {
            return None;
        }
        let h: f64 = parts[0].parse().ok()?;
        let m: f64 = parts[1].parse().ok()?;
        let sec: f64 = parts[2].parse().ok()?;
        Some(h * 3600.0 + m * 60.0 + sec)
    }
    let mut caps = vec![];
    for block in text.replace("\r\n", "\n").split("\n\n") {
        let mut lines = block.lines().map(str::trim).filter(|l| !l.is_empty());
        let first = match lines.next() {
            Some(l) => l,
            None => continue,
        };
        let timing = if first.contains("-->") { first } else { match lines.next() { Some(l) => l, None => continue } };
        let Some((a, b)) = timing.split_once("-->") else { continue };
        let (Some(from), Some(to)) = (parse_ts(a), parse_ts(b.split_whitespace().next().unwrap_or(""))) else { continue };
        let body: Vec<&str> = lines.collect();
        if !body.is_empty() && to > from {
            caps.push(Caption { from, to, text: body.join(" ") });
        }
    }
    caps
}

pub fn format_srt(caps: &[Caption]) -> String {
    fn ts(t: f64) -> String {
        let ms = (t.max(0.0) * 1000.0).round() as u64;
        let h = ms / 3_600_000;
        let m = (ms / 60_000) % 60;
        let s = (ms / 1000) % 60;
        let r = ms % 1000;
        format!("{h:02}:{m:02}:{s:02},{r:03}")
    }
    let mut out = String::new();
    for (i, c) in caps.iter().enumerate() {
        out.push_str(&format!("{}\n{} --> {}\n{}\n\n", i + 1, ts(c.from), ts(c.to), c.text.trim()));
    }
    out
}

/// Generate timed captions automatically:
/// 1. OpenAI/Groq-compatible Whisper API (if API URL/key configured or env var set),
/// 2. Local `whisper` / `whisper-cli` on PATH,
/// 3. Built-in Windows Speech Recognition (`System.Speech`, zero setup).
pub fn auto_caption(exe: &Path, video: &Path, cfg: &Config) -> Result<Vec<Caption>> {
    let stamp = std::process::id();
    let wav = record::Temp(std::env::temp_dir().join(format!("hyprcapture-cap-{stamp}.wav")));
    let st = Command::new(exe)
        .creation_flags(crate::ocr::NO_WINDOW | BELOW_NORMAL)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(video)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-c:a", "pcm_s16le"])
        .arg(&wav.0)
        .stdin(Stdio::null())
        .status()?;
    if !st.success() || !wav.0.is_file() {
        bail!("Could not extract audio track for auto-caption");
    }

    // 1. Whisper API (Settings > Upload > Caption API, or OPENAI_API_KEY / GROQ_API_KEY)
    let api_key = if !cfg.caption_api_key.trim().is_empty() {
        cfg.caption_api_key.trim().to_string()
    } else if let Ok(k) = std::env::var("GROQ_API_KEY") {
        k
    } else if let Ok(k) = std::env::var("OPENAI_API_KEY") {
        k
    } else {
        String::new()
    };
    let api_url = if !cfg.caption_api_url.trim().is_empty() {
        cfg.caption_api_url.trim().to_string()
    } else if std::env::var("GROQ_API_KEY").is_ok() && cfg.caption_api_key.trim().is_empty() {
        "https://api.groq.com/openai/v1/audio/transcriptions".into()
    } else {
        "https://api.openai.com/v1/audio/transcriptions".into()
    };
    if !api_key.is_empty() || !cfg.caption_api_url.trim().is_empty() {
        let model = if cfg.caption_model.trim().is_empty() {
            if api_url.contains("groq.com") { "whisper-large-v3-turbo" } else { "whisper-1" }
        } else {
            cfg.caption_model.trim()
        };
        let mut c = Command::new("curl.exe");
        c.creation_flags(crate::ocr::NO_WINDOW).args(["-sS", "--fail-with-body", "-X", "POST", &api_url]);
        if !api_key.is_empty() {
            c.args(["-H", &format!("Authorization: Bearer {api_key}")]);
        }
        c.args(["-F", &format!("file=@{}", wav.0.display()), "-F", &format!("model={model}"), "-F", "response_format=srt"]);
        if let Ok(out) = c.output()
            && out.status.success()
        {
            let caps = parse_srt(&String::from_utf8_lossy(&out.stdout));
            if !caps.is_empty() {
                return Ok(caps);
            }
        }
    }

    // 2. Local whisper CLI on PATH
    for bin in ["whisper", "faster-whisper"] {
        let dir = std::env::temp_dir().join(format!("hyprcapture-wout-{stamp}"));
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(o) = Command::new(bin)
            .creation_flags(crate::ocr::NO_WINDOW | BELOW_NORMAL)
            .arg(&wav.0)
            .args(["--output_format", "srt", "--output_dir"])
            .arg(&dir)
            .stdin(Stdio::null())
            .output()
            && o.status.success()
        {
            let srt_path = dir.join(format!("{}.srt", wav.0.file_stem().unwrap_or_default().to_string_lossy()));
            if let Ok(txt) = std::fs::read_to_string(&srt_path) {
                let _ = std::fs::remove_dir_all(&dir);
                let caps = parse_srt(&txt);
                if !caps.is_empty() {
                    return Ok(caps);
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    // 3. Built-in Windows Speech Recognition (offline, zero setup)
    let ps = r#"
param([string]$Wav)
Add-Type -AssemblyName System.Speech
$rec = New-Object System.Speech.Recognition.SpeechRecognitionEngine
$rec.LoadGrammar((New-Object System.Speech.Recognition.DictationGrammar))
$rec.SetInputToWaveFile($Wav)
while ($true) {
    $res = $rec.Recognize()
    if ($null -eq $res) { break }
    $a = $res.Audio.AudioPosition.TotalSeconds
    $b = $a + $res.Audio.Duration.TotalSeconds
    $t = $res.Text.Trim()
    if ($t.Length -gt 0) {
        Write-Output ("{0:F3}|{1:F3}|{2}" -f $a, $b, $t)
    }
}
$rec.Dispose()
"#;
    let script = record::Temp(std::env::temp_dir().join(format!("hyprcapture-speech-{stamp}.ps1")));
    std::fs::write(&script.0, ps)?;
    let out = Command::new("powershell.exe")
        .creation_flags(crate::ocr::NO_WINDOW | BELOW_NORMAL)
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script.0)
        .arg(&wav.0)
        .stdin(Stdio::null())
        .output()
        .context("Windows Speech Recognition failed")?;
    let mut caps = vec![];
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let parts: Vec<&str> = line.splitn(3, '|').collect();
        if parts.len() == 3
            && let (Ok(from), Ok(to)) = (parts[0].trim().parse::<f64>(), parts[1].trim().parse::<f64>())
        {
            let text = parts[2].trim();
            if !text.is_empty() && to > from {
                caps.push(Caption { from, to, text: text.to_string() });
            }
        }
    }
    if caps.is_empty() {
        bail!("No speech detected. For better multilingual accuracy, set a Groq/OpenAI Whisper key in Settings > Upload.");
    }
    Ok(caps)
}

// ---- WYSIWYG Direct2D GPU frame compositor ----

/// Apply lightweight CPU brightness/contrast/saturation only when non-default.
pub fn adjust_color(img: &Image, brightness: f32, contrast: f32, saturation: f32) -> Image {
    if brightness.abs() <= 0.005 && (contrast - 1.0).abs() <= 0.005 && (saturation - 1.0).abs() <= 0.005 {
        return img.clone();
    }
    use rayon::prelude::*;
    let b_add = brightness * 255.0;
    let mut px = vec![0u8; img.px.len()];
    px.par_chunks_exact_mut(4).zip(img.px.par_chunks_exact(4)).for_each(|(o, p)| {
        let mut b = (p[0] as f32 - 128.0) * contrast + 128.0 + b_add;
        let mut g = (p[1] as f32 - 128.0) * contrast + 128.0 + b_add;
        let mut r = (p[2] as f32 - 128.0) * contrast + 128.0 + b_add;
        if (saturation - 1.0).abs() > 0.005 {
            let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            r = luma + (r - luma) * saturation;
            g = luma + (g - luma) * saturation;
            b = luma + (b - luma) * saturation;
        }
        o[0] = b.clamp(0.0, 255.0) as u8;
        o[1] = g.clamp(0.0, 255.0) as u8;
        o[2] = r.clamp(0.0, 255.0) as u8;
        o[3] = p[3];
    });
    Image::new(img.w, img.h, px)
}

/// Apply crop + rotate + flip to a frame cleanly.
pub fn transform_frame(img: &Image, crop: [f32; 4], rotate: u8, flip_h: bool, flip_v: bool) -> Image {
    let mut cur = if crop[0] > 0.002 || crop[1] > 0.002 || crop[2] < 0.998 || crop[3] < 0.998 {
        let x = (crop[0] * img.w as f32).round() as i32;
        let y = (crop[1] * img.h as f32).round() as i32;
        let w = (crop[2] * img.w as f32).round().max(2.0) as i32;
        let h = (crop[3] * img.h as f32).round().max(2.0) as i32;
        img.crop(Rect::new(x, y, w, h))
    } else {
        img.clone()
    };
    if rotate == 0 && !flip_h && !flip_v {
        return cur;
    }
    let (sw, sh) = (cur.w as usize, cur.h as usize);
    let (dw, dh) = if rotate % 2 == 1 { (sh, sw) } else { (sw, sh) };
    let mut out = vec![0u8; dw * dh * 4];
    for y in 0..sh {
        for x in 0..sw {
            let sx = if flip_h { sw - 1 - x } else { x };
            let sy = if flip_v { sh - 1 - y } else { y };
            let (dx, dy) = match rotate % 4 {
                1 => (sh - 1 - sy, sx),
                2 => (sw - 1 - sx, sh - 1 - sy),
                3 => (sy, sw - 1 - sx),
                _ => (sx, sy),
            };
            let si = (y * sw + x) * 4;
            let di = (dy * dw + dx) * 4;
            out[di..di + 4].copy_from_slice(&cur.px[si..si + 4]);
        }
    }
    cur = Image::new(dw as i32, dh as i32, out);
    cur
}

/// Recordly-style closed-form damped harmonic oscillator spring step.
#[derive(Clone, Copy)]
struct Spring {
    val: f64,
    vel: f64,
}
impl Spring {
    fn new(v: f64) -> Self {
        Self { val: v, vel: 0.0 }
    }
    fn step(&mut self, target: f64, dt: f64, stiffness: f64, damping: f64, mass: f64) {
        let delta = target - self.val;
        if delta.abs() < 1e-5 && self.vel.abs() < 1e-4 {
            self.val = target;
            self.vel = 0.0;
            return;
        }
        let w0 = (stiffness / mass).sqrt();
        let zeta = damping / (2.0 * (stiffness * mass).sqrt());
        let v0 = -self.vel;
        let eval = |t: f64| -> f64 {
            let env = (-zeta * w0 * t).exp();
            if zeta < 0.9999 {
                let wd = w0 * (1.0 - zeta * zeta).sqrt();
                target - env * (((v0 + zeta * w0 * delta) / wd) * (wd * t).sin() + delta * (wd * t).cos())
            } else if zeta <= 1.0001 {
                target - env * (delta + (v0 + w0 * delta) * t)
            } else {
                let wd = w0 * (zeta * zeta - 1.0).sqrt();
                let x = (wd * t).min(80.0);
                target - (env * ((v0 + zeta * w0 * delta) * x.sinh() + wd * delta * x.cosh())) / wd
            }
        };
        let next = eval(dt);
        // Overshoot guard for critically/overdamped springs (prevents jelly wobble on moving targets).
        if zeta >= 0.9999 && ((self.val <= target && next > target) || (self.val >= target && next < target)) {
            self.val = target;
            self.vel = 0.0;
            return;
        }
        let eps = 1e-4;
        self.vel = (eval(dt + eps) - next) / eps;
        self.val = next;
    }
}

fn ease_out_cubic(t: f64) -> f64 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

fn ease_in_out_cubic(t: f64) -> f64 {
    let x = t.clamp(0.0, 1.0);
    if x < 0.5 { 4.0 * x * x * x } else { 1.0 - (-2.0 * x + 2.0).powi(3) / 2.0 }
}

/// Evaluate raw desired zoom target `(scale, cx, cy)` at time `t`, connecting nearby zoom blocks
/// smoothly so the camera pans across instead of slamming out to 1x between clicks.
fn raw_zoom_target(sorted: &[&ZoomKey], style: ZoomStyle, t: f64) -> (f64, f64, f64) {
    if sorted.is_empty() {
        return (1.0, 0.5, 0.5);
    }
    let (in_dur, out_dur, connect_gap): (f64, f64, f64) = match style {
        ZoomStyle::Snappy => (0.55, 0.50, 0.85),
        ZoomStyle::Smooth => (0.95, 0.80, 1.25),
        ZoomStyle::Cinematic => (1.25, 1.05, 1.50),
    };
    for (i, z) in sorted.iter().enumerate() {
        // Check if `t` falls inside a connected pan bridge between previous zoom and this zoom.
        if i > 0 {
            let prev = sorted[i - 1];
            let gap = z.from - prev.to;
            if gap > 0.0 && gap <= connect_gap && t >= prev.to && t <= z.from {
                let p = ease_in_out_cubic((t - prev.to) / gap);
                let s = prev.scale as f64 + (z.scale as f64 - prev.scale as f64) * p;
                let cx = prev.cx as f64 + (z.cx as f64 - prev.cx as f64) * p;
                let cy = prev.cy as f64 + (z.cy as f64 - prev.cy as f64) * p;
                return (s, cx, cy);
            }
        }
        if t >= z.from && t <= z.to {
            let connected_prev = i > 0 && (z.from - sorted[i - 1].to) <= connect_gap && z.from >= sorted[i - 1].to - 0.05;
            let connected_next = i + 1 < sorted.len() && (sorted[i + 1].from - z.to) <= connect_gap && sorted[i + 1].from >= z.to - 0.05;
            let dur = (z.to - z.from).max(0.1);
            let k_in = if connected_prev {
                1.0
            } else {
                let d = in_dur.min(dur * 0.55);
                ease_in_out_cubic((t - z.from) / d)
            };
            let k_out = if connected_next {
                1.0
            } else {
                let d = out_dur.min(dur * 0.5);
                ease_out_cubic((z.to - t) / d)
            };
            let k = k_in.min(k_out);
            let s = 1.0 + (z.scale as f64 - 1.0) * k;
            // Ease focus smoothly from center when entering from 1x, stay locked when panning between zooms.
            let fk = if connected_prev { 1.0 } else { ease_out_cubic(((t - z.from) / (in_dur * 0.7).min(dur)).clamp(0.0, 1.0)) };
            let cx = 0.5 + (z.cx as f64 - 0.5) * fk;
            let cy = 0.5 + (z.cy as f64 - 0.5) * fk;
            return (s, cx, cy);
        }
    }
    (1.0, 0.5, 0.5)
}

/// Deterministic spring-filtered camera `(scale, cx, cy)` at time `t`.
/// Integrates over a 3.0s rolling history window (~2-3 microseconds) so scrub, playback, and export match identically.
pub fn camera_state_at(zooms: &[ZoomKey], style: ZoomStyle, t: f64) -> (f32, f32, f32) {
    if zooms.is_empty() {
        return (1.0, 0.5, 0.5);
    }
    let mut sorted: Vec<&ZoomKey> = zooms.iter().collect();
    sorted.sort_by(|a, b| a.from.total_cmp(&b.from));

    // Spring parameters ported directly from Recordly's getZoomSpringConfig (ζ ≈ 1.05).
    let (stiffness, damping, mass) = match style {
        ZoomStyle::Snappy => (180.0, 28.0, 0.85),
        ZoomStyle::Smooth => (100.0, 21.0, 1.0),
        ZoomStyle::Cinematic => (85.0, 25.0, 1.6),
    };
    let window = 3.2;
    let start = (t - window).max(0.0);
    let dt = 1.0 / 120.0;
    let (s0, x0, y0) = raw_zoom_target(&sorted, style, start);
    let mut sp_s = Spring::new(s0);
    let mut sp_x = Spring::new(x0);
    let mut sp_y = Spring::new(y0);
    let steps = ((t - start) / dt).ceil().max(0.0) as usize;
    if steps > 0 {
        let h = (t - start) / steps as f64;
        for i in 1..=steps {
            let ti = start + i as f64 * h;
            let (ts, tx, ty) = raw_zoom_target(&sorted, style, ti);
            sp_s.step(ts, h, stiffness, damping, mass);
            sp_x.step(tx, h, stiffness, damping, mass);
            sp_y.step(ty, h, stiffness, damping, mass);
        }
    }
    let s = sp_s.val.clamp(1.0, 4.0) as f32;
    let half = 0.5 / s;
    let cx = (sp_x.val as f32).clamp(half, 1.0 - half);
    let cy = (sp_y.val as f32).clamp(half, 1.0 - half);
    (s, cx, cy)
}

/// Recordly-style stable cursor shape lookup: skips transient click-down flips so hand/text cursors never flicker.
fn find_stable_cursor_kind(trail: &[CursorSample], t: f64) -> CursorKind {
    let idx = trail.partition_point(|s| s.t <= t);
    if idx == 0 {
        return trail.first().map_or(CursorKind::Arrow, |s| s.kind);
    }
    let cur = trail[idx - 1];
    if !cur.down {
        return cur.kind;
    }
    // During an active press, prefer the latest non-pressed cursor shape within the prior 140ms.
    for s in trail[..idx].iter().rev() {
        if cur.t - s.t > 0.14 {
            break;
        }
        if !s.down {
            return s.kind;
        }
    }
    cur.kind
}

/// Recordly-style idle opacity: fades smoothly to 0 when cursor has been stationary and unclicked for >2.5s.
fn cursor_idle_opacity(trail: &[CursorSample], t: f64, enabled: bool) -> f32 {
    if !enabled || trail.len() < 2 {
        return 1.0;
    }
    let idx = trail.partition_point(|s| s.t <= t);
    if idx == 0 {
        return 1.0;
    }
    let cur = trail[idx - 1];
    if cur.down {
        return 1.0;
    }
    let mut last_move = trail[0].t;
    for s in trail[..idx].iter().rev() {
        if s.down || (s.x - cur.x).hypot(s.y - cur.y) > 0.003 {
            last_move = s.t;
            break;
        }
    }
    let idle = t - last_move;
    const IDLE_DELAY: f64 = 2.5;
    const FADE_DUR: f64 = 0.35;
    if idle <= IDLE_DELAY {
        1.0
    } else {
        (1.0 - ((idle - IDLE_DELAY) / FADE_DUR) as f32).clamp(0.0, 1.0)
    }
}

/// Sample & spring-smooth the recorded cursor trail at `t` -> `(x, y, sway_rad, click_scale, kind, opacity)`.
fn smoothed_cursor_at(trail: &[CursorSample], t: f64, sway_on: bool, idle_hide: bool) -> Option<(f32, f32, f32, f32, CursorKind, f32)> {
    if trail.is_empty() {
        return None;
    }
    let opacity = cursor_idle_opacity(trail, t, idle_hide);
    if opacity <= 0.01 {
        return None;
    }
    let sample_raw = |at: f64| -> (f64, f64, bool) {
        let idx = trail.partition_point(|s| s.t <= at);
        if idx == 0 {
            let s = trail[0];
            return (s.x as f64, s.y as f64, s.down);
        }
        if idx >= trail.len() {
            let s = trail[trail.len() - 1];
            return (s.x as f64, s.y as f64, s.down);
        }
        let a = trail[idx - 1];
        let b = trail[idx];
        let f = ((at - a.t) / (b.t - a.t).max(1e-5)).clamp(0.0, 1.0);
        (a.x as f64 + (b.x as f64 - a.x as f64) * f, a.y as f64 + (b.y as f64 - a.y as f64) * f, a.down)
    };
    let start = (t - 1.2).max(0.0);
    let dt = 1.0 / 120.0;
    let (x0, y0, _) = sample_raw(start);
    let mut sx = Spring::new(x0);
    let mut sy = Spring::new(y0);
    let mut down = false;
    let steps = ((t - start) / dt).ceil().max(1.0) as usize;
    let h = ((t - start) / steps as f64).max(1e-4);
    for i in 1..=steps {
        let ti = start + i as f64 * h;
        let (rx, ry, d) = sample_raw(ti);
        sx.step(rx, h, 340.0, 38.0, 1.0);
        sy.step(ry, h, 340.0, 38.0, 1.0);
        down = d;
    }
    let kind = find_stable_cursor_kind(trail, t);
    let sway_mul = match kind {
        CursorKind::Arrow => 0.22,
        CursorKind::Pointer => 0.10,
        _ => 0.0,
    };
    let sway = if sway_on && sway_mul > 0.0 { (sx.vel * sway_mul).clamp(-0.28, 0.28) as f32 } else { 0.0 };
    let bounce = if down { 0.86 } else { 1.0 };
    Some((sx.val.clamp(0.0, 1.0) as f32, sy.val.clamp(0.0, 1.0) as f32, sway, bounce, kind, opacity))
}

/// Draw a vector-sharp adaptive cursor matching the live OS cursor shape (never pixelates even at 3x zoom).
fn draw_vector_cursor(c: &Canvas, pos: P, size: f32, sway_rad: f32, kind: CursorKind, opacity: f32) {
    let k = size / 24.0;
    let deg = sway_rad.to_degrees();
    c.layer(opacity, None, || match kind {
        CursorKind::Arrow => {
            let pts: [P; 7] = [(0.0, 0.0), (0.0, 20.5), (5.2, 16.0), (8.6, 23.0), (11.6, 21.6), (8.3, 14.8), (14.6, 14.4)];
            let segs: Vec<Seg> = pts[1..].iter().map(|&(x, y)| Seg::Line((x * k, y * k))).collect();
            let geo = c.geometry((0.0, 0.0), &segs, true);
            let m = Matrix3x2::rotation(deg) * Matrix3x2::translation(pos.0, pos.1);
            let ms = Matrix3x2::rotation(deg) * Matrix3x2::translation(pos.0 + 1.2 * k, pos.1 + 2.2 * k);
            c.with(ms, || c.fill_geo(&geo, alpha(rgb(0x000000), 0.30)));
            c.with(m, || {
                c.stroke_geo(&geo, 2.4 * k, 0, false, rgb(0xffffff));
                c.fill_geo(&geo, rgb(0x111113));
            });
        }
        CursorKind::Pointer => {
            // Crisp macOS/Recordly pointing hand (hotspot at index fingertip (0, 0))
            let pts: [P; 14] = [
                (0.0, 0.0),
                (2.2, 0.4),
                (2.4, 8.2),
                (5.2, 7.2),
                (6.4, 8.8),
                (8.6, 8.0),
                (10.0, 9.6),
                (11.6, 9.8),
                (12.2, 14.8),
                (10.0, 20.5),
                (2.2, 20.5),
                (-3.8, 13.8),
                (-4.6, 11.4),
                (-2.0, 10.6),
            ];
            let mut segs: Vec<Seg> = pts[1..].iter().map(|&(x, y)| Seg::Line((x * k, y * k))).collect();
            segs.push(Seg::Line((-1.8 * k, 12.2 * k)));
            segs.push(Seg::Line((-1.8 * k, 1.4 * k)));
            let geo = c.geometry((0.0, 0.0), &segs, true);
            let m = Matrix3x2::rotation(deg) * Matrix3x2::translation(pos.0, pos.1);
            let ms = Matrix3x2::rotation(deg) * Matrix3x2::translation(pos.0 + 1.1 * k, pos.1 + 2.0 * k);
            c.with(ms, || c.fill_geo(&geo, alpha(rgb(0x000000), 0.28)));
            c.with(m, || {
                c.stroke_geo(&geo, 2.6 * k, 0, false, rgb(0x111113));
                c.fill_geo(&geo, rgb(0xffffff));
            });
        }
        CursorKind::Text => {
            // Crisp serif I-beam (hotspot at center)
            let h = 9.5 * k;
            let w = 4.2 * k;
            let draw_beam = |stroke: f32, col: Color| {
                c.line((pos.0, pos.1 - h), (pos.0, pos.1 + h), stroke, col);
                c.line((pos.0 - w, pos.1 - h), (pos.0 + w, pos.1 - h), stroke, col);
                c.line((pos.0 - w, pos.1 + h), (pos.0 + w, pos.1 + h), stroke, col);
            };
            draw_beam(4.2 * k, rgb(0xffffff));
            draw_beam(1.8 * k, rgb(0x111113));
        }
        CursorKind::Crosshair => {
            let r = 9.5 * k;
            let g = 2.6 * k;
            let draw_cross = |stroke: f32, col: Color| {
                c.line((pos.0 - r, pos.1), (pos.0 - g, pos.1), stroke, col);
                c.line((pos.0 + g, pos.1), (pos.0 + r, pos.1), stroke, col);
                c.line((pos.0, pos.1 - r), (pos.0, pos.1 - g), stroke, col);
                c.line((pos.0, pos.1 + g), (pos.0, pos.1 + r), stroke, col);
            };
            draw_cross(4.0 * k, rgb(0xffffff));
            draw_cross(1.8 * k, rgb(0x111113));
            c.circle(pos, 1.3 * k, rgb(0x111113));
        }
        CursorKind::ResizeEw | CursorKind::ResizeNs | CursorKind::ResizeNwse | CursorKind::ResizeNesw => {
            let angle = match kind {
                CursorKind::ResizeEw => 0.0f32,
                CursorKind::ResizeNs => 90.0,
                CursorKind::ResizeNwse => 45.0,
                _ => -45.0,
            };
            let pts: [P; 10] = [
                (-10.5, 0.0),
                (-5.2, -4.6),
                (-5.2, -1.7),
                (5.2, -1.7),
                (5.2, -4.6),
                (10.5, 0.0),
                (5.2, 4.6),
                (5.2, 1.7),
                (-5.2, 1.7),
                (-5.2, 4.6),
            ];
            let segs: Vec<Seg> = pts[1..].iter().map(|&(x, y)| Seg::Line((x * k, y * k))).collect();
            let geo = c.geometry((pts[0].0 * k, pts[0].1 * k), &segs, true);
            let m = Matrix3x2::rotation(angle) * Matrix3x2::translation(pos.0, pos.1);
            c.with(m, || {
                c.stroke_geo(&geo, 2.4 * k, 0, false, rgb(0xffffff));
                c.fill_geo(&geo, rgb(0x111113));
            });
        }
        CursorKind::Move => {
            for angle in [0.0f32, 90.0] {
                let pts: [P; 10] = [
                    (-10.5, 0.0),
                    (-5.8, -4.0),
                    (-5.8, -1.5),
                    (5.8, -1.5),
                    (5.8, -4.0),
                    (10.5, 0.0),
                    (5.8, 4.0),
                    (5.8, 1.5),
                    (-5.8, 1.5),
                    (-5.8, 4.0),
                ];
                let segs: Vec<Seg> = pts[1..].iter().map(|&(x, y)| Seg::Line((x * k, y * k))).collect();
                let geo = c.geometry((pts[0].0 * k, pts[0].1 * k), &segs, true);
                let m = Matrix3x2::rotation(angle) * Matrix3x2::translation(pos.0, pos.1);
                c.with(m, || {
                    c.stroke_geo(&geo, 2.2 * k, 0, false, rgb(0xffffff));
                    c.fill_geo(&geo, rgb(0x111113));
                });
            }
        }
    });
}

/// Render a single composited video frame inside `bounds` (works for both live Preview and Export!).
#[allow(clippy::too_many_arguments)]
pub fn compose_frame(c: &Canvas, bounds: RectF, base: &Image, cam: Option<&Image>, clicks: &[ClickEvent], cursor_trail: &[CursorSample], t: f64, edit: &Edit, cache: &Cache) {
    let base_t = transform_frame(base, edit.crop, edit.rotate, edit.flip_h, edit.flip_v);
    let base_c = adjust_color(&base_t, edit.brightness, edit.contrast, edit.saturation);
    let cam_layout = edit.segment_at(t).map_or(CamLayout::Bubble, |(_, s)| s.cam);
    let show_cam = edit.has_cam() && cam.is_some() && cam_layout != CamLayout::Hidden;

    // 1. Backdrop background (gradients, solid, or custom wallpaper image)
    let inner = if edit.backdrop.on {
        let (fw, fh, inside) = edit.backdrop.frame(base_c.w as f32, base_c.h as f32);
        let sx = bounds.w / fw.max(1.0);
        let sy = bounds.h / fh.max(1.0);
        if !edit.backdrop.clear {
            if let Some(pic) = &edit.backdrop.picture {
                let k = (bounds.w / pic.0.w as f32).max(bounds.h / pic.0.h as f32);
                let (pw, ph) = (pic.0.w as f32 * k, pic.0.h as f32 * k);
                c.clip(bounds, || c.image(&pic.0, RectF::new(bounds.cx() - pw * 0.5, bounds.cy() - ph * 0.5, pw, ph), 1.0));
            } else {
                let a = edit.backdrop.angle.to_radians();
                let (dx, dy) = (a.cos() * bounds.w * 0.5, a.sin() * bounds.h * 0.5);
                c.gradient(bounds, (bounds.cx() - dx, bounds.cy() - dy), (bounds.cx() + dx, bounds.cy() + dy), &[(0.0, edit.backdrop.from), (1.0, edit.backdrop.to)]);
            }
        }
        RectF::new(bounds.x + inside.x * sx, bounds.y + inside.y * sy, inside.w * sx, inside.h * sy)
    } else {
        bounds
    };

    // 2. Side-by-side split when segment uses SideBySide camera layout
    let (vid_rect, side_cam_rect) = if show_cam && cam_layout == CamLayout::SideBySide {
        let gap = (inner.w * 0.015).max(8.0);
        let cam_w = (inner.w * 0.30).clamp(100.0, inner.w * 0.42);
        let main_w = (inner.w - cam_w - gap).max(16.0);
        (RectF::new(inner.x, inner.y, main_w, inner.h), Some(RectF::new(inner.x + main_w + gap, inner.y, cam_w, inner.h)))
    } else {
        (inner, None)
    };

    let radius = if edit.backdrop.on { (edit.backdrop.radius * (vid_rect.w / base_c.w.max(1) as f32)).min(vid_rect.w.min(vid_rect.h) * 0.25) } else { 0.0 };

    // Subtle elevation shadow behind the rounded video card when Backdrop is enabled
    if edit.backdrop.on && edit.backdrop.shadow > 0.5 {
        let sh = edit.backdrop.shadow * (vid_rect.w / base_c.w.max(1) as f32) * 0.35;
        for step in [1.0f32, 0.5] {
            let sr = vid_rect.inset(-sh * step * 0.35).offset(0.0, sh * step * 0.35);
            c.rrect(sr, radius + sh * step * 0.2, alpha(rgb(0x000000), 0.16));
        }
    }

    // 3. Draw main video frame with Recordly-style spring zoom, high-quality cubic source sub-rect,
    //    and velocity-scaled temporal motion blur (zero blur when settled, cinema smooth in motion).
    let (z_scale, z_cx, z_cy) = edit.zoom_at(t);
    let (prev_s, prev_x, prev_y) = if !edit.zooms.is_empty() && edit.motion_blur > 0.05 {
        edit.zoom_at((t - 0.016).max(0.0))
    } else {
        (z_scale, z_cx, z_cy)
    };
    let cam_speed = (z_scale - prev_s).abs() * 2.4 + (z_cx - prev_x).hypot(z_cy - prev_y) * 3.5;
    let blur_samples: usize = if edit.motion_blur > 0.05 && cam_speed > 0.012 { 4 } else { 1 };
    let shutter = (0.022 * edit.motion_blur as f64).clamp(0.004, 0.032);

    let clip_geo = (radius > 0.5).then(|| c.rrect_geometry(vid_rect, radius));
    let draw_video_content = |c: &Canvas| {
        let draw_base = |c: &Canvas| {
            let k = (vid_rect.w / base_c.w as f32).min(vid_rect.h / base_c.h as f32);
            let (dw, dh) = (base_c.w as f32 * k, base_c.h as f32 * k);
            let dst = RectF::new(vid_rect.cx() - dw * 0.5, vid_rect.cy() - dh * 0.5, dw, dh);
            c.fill(vid_rect, rgb(0x101012));

            // Upload full-resolution bitmap once (Direct2D caches GPU texture across sub-samples).
            let key = crate::ui::id((std::sync::Arc::as_ptr(&base_c.px) as usize, "vid_hq"));
            let bmp = cache.get(key, &base_c, || c.gpu.upload(&base_c, c.hdr).ok());

            let draw_sample = |c: &Canvas, s_val: f32, cx: f32, cy: f32, opacity: f32| {
                let sw = base_c.w as f32 / s_val;
                let sh = base_c.h as f32 / s_val;
                let sx = (cx * base_c.w as f32 - sw * 0.5).clamp(0.0, (base_c.w as f32 - sw).max(0.0));
                let sy = (cy * base_c.h as f32 - sh * 0.5).clamp(0.0, (base_c.h as f32 - sh).max(0.0));
                if let Some(b) = &bmp {
                    // Direct source sub-rect sampling with GPU HIGH_QUALITY_CUBIC (razor sharp!)
                    c.bitmap(b, dst, Some(RectF::new(sx, sy, sw, sh)), opacity, true);
                } else {
                    cache.image(c, &base_c, dst, true);
                }
            };

            if blur_samples == 1 {
                draw_sample(c, z_scale, z_cx, z_cy, 1.0);
            } else {
                // Equal-weight temporal accumulation: sample i uses opacity 1/(i+1) -> exact average!
                for i in 0..blur_samples {
                    let frac = i as f64 / (blur_samples - 1) as f64;
                    let ti = (t - shutter * (1.0 - frac)).max(0.0);
                    let (ss, sx, sy) = if i + 1 == blur_samples { (z_scale, z_cx, z_cy) } else { edit.zoom_at(ti) };
                    draw_sample(c, ss, sx, sy, 1.0 / (i + 1) as f32);
                }
            }

            // Transform overlays and click ripples into the exact same zoomed viewport coordinates.
            let sw_n = 1.0 / z_scale;
            let sx_n = (z_cx - sw_n * 0.5).clamp(0.0, (1.0 - sw_n).max(0.0));
            let sy_n = (z_cy - sw_n * 0.5).clamp(0.0, (1.0 - sw_n).max(0.0));
            let ov_dst = RectF::new(dst.x - sx_n * dst.w * z_scale, dst.y - sy_n * dst.h * z_scale, dst.w * z_scale, dst.h * z_scale);
            draw_overlays(c, ov_dst, &base_c, t, &edit.overlays);
            if edit.show_clicks && !clicks.is_empty() {
                for cl in clicks {
                    let dt = t - cl.t;
                    if (0.0..=0.38).contains(&dt) {
                        let p = ease_out_cubic(dt / 0.38) as f32;
                        let px = ov_dst.x + cl.x * ov_dst.w;
                        let py = ov_dst.y + cl.y * ov_dst.h;
                        let r = (6.0 + 26.0 * p) * (dst.w / 1280.0).clamp(0.6, 1.8);
                        let a = (1.0 - p) * 0.8;
                        c.ring((px, py), r, 2.5, alpha(rgb(0x60a5fa), a));
                        c.circle((px, py), r * 0.35, alpha(rgb(0x60a5fa), a * 0.25));
                    }
                }
            }
            if edit.cursor_smooth && !cursor_trail.is_empty()
                && let Some((cx, cy, sway, bounce, kind, opacity)) = smoothed_cursor_at(cursor_trail, t, edit.cursor_sway, edit.cursor_idle_hide)
            {
                let px = ov_dst.x + cx * ov_dst.w;
                let py = ov_dst.y + cy * ov_dst.h;
                // Recordly-style zoom compensation: cursor scales smoothly with zoom according to `cursor_zoom_scale`.
                let zoom_comp = z_scale.max(1.0).powf(edit.cursor_zoom_scale.clamp(0.0, 1.0));
                let sz = 24.0 * edit.cursor_scale * zoom_comp * bounce * (dst.w / 1280.0).clamp(0.65, 2.0);
                draw_vector_cursor(c, (px, py), sz, sway, kind, opacity);
            }
        };
        if let Some(geo) = &clip_geo {
            c.layer(1.0, Some(geo), || draw_base(c));
        } else {
            c.clip(vid_rect, || draw_base(c));
        }
    };
    draw_video_content(c);

    // 4. Camera overlay (either SideBySide panel or Loom-style floating Bubble)
    if let (true, Some(cam_img)) = (show_cam, cam) {
        let cam_rect = if let Some(sr) = side_cam_rect {
            sr
        } else {
            let h = (vid_rect.h * edit.cam.meta.size).clamp(48.0, vid_rect.h * 0.6);
            let w = match edit.cam.meta.shape {
                CameraShape::Phone => h * 9.0 / 16.0,
                CameraShape::Circle | CameraShape::Rounded => h,
            };
            let cx = vid_rect.x + vid_rect.w * edit.cam.meta.x;
            let cy = vid_rect.y + vid_rect.h * edit.cam.meta.y;
            RectF::new((cx - w * 0.5).clamp(vid_rect.x + 8.0, (vid_rect.r() - w - 8.0).max(vid_rect.x)), (cy - h * 0.5).clamp(vid_rect.y + 8.0, (vid_rect.b() - h - 8.0).max(vid_rect.y)), w, h)
        };
        let cam_rad = if side_cam_rect.is_some() {
            radius.max(10.0)
        } else {
            match edit.cam.meta.shape {
                CameraShape::Circle => cam_rect.w.min(cam_rect.h) * 0.5,
                CameraShape::Rounded => cam_rect.w.min(cam_rect.h) * 0.2,
                CameraShape::Phone => cam_rect.w * 0.16,
            }
        };
        let draw_cam_pixels = || {
            let k = (cam_rect.w / cam_img.w as f32).max(cam_rect.h / cam_img.h as f32);
            let (dw, dh) = (cam_img.w as f32 * k, cam_img.h as f32 * k);
            let dst = RectF::new(cam_rect.cx() - dw * 0.5, cam_rect.cy() - dh * 0.5, dw, dh);
            if edit.cam.meta.mirror {
                let m = Matrix3x2::translation(-cam_rect.cx(), -cam_rect.cy()) * Matrix3x2::scale(-1.0, 1.0) * Matrix3x2::translation(cam_rect.cx(), cam_rect.cy());
                c.with(m, || c.image(cam_img, dst, 1.0));
            } else {
                c.image(cam_img, dst, 1.0);
            }
        };
        if side_cam_rect.is_none() && edit.cam.meta.shape == CameraShape::Circle && edit.cam.meta.soft_edge {
            // Soft feathered circular webcam bubble (matching Recordly/Loom reference aesthetic).
            c.feathered_circle(cam_rect, 1.0, 0.16, draw_cam_pixels);
        } else {
            if side_cam_rect.is_none() {
                c.rrect(cam_rect.offset(0.0, 4.0).inset(-1.0), cam_rad + 1.0, alpha(rgb(0x000000), 0.24));
            }
            let cam_clip = c.rrect_geometry(cam_rect, cam_rad);
            c.layer(1.0, Some(&cam_clip), draw_cam_pixels);
            let bw = if edit.cam.meta.shape == CameraShape::Phone && side_cam_rect.is_none() { 2.5 } else { 1.2 };
            c.frame(cam_rect.inset(bw * 0.5), (cam_rad - bw * 0.5).max(1.0), bw, alpha(rgb(0xffffff), 0.28));
        }
    }

    // 5. Burned-in subtitles / captions (Recordly-style dark pill with active word highlighting)
    if let Some(cap) = edit.active_caption_item(t) {
        let fs = (bounds.h * 0.036).clamp(13.0, 42.0);
        let font = ui_bold(fs);
        let words: Vec<&str> = cap.text.split_whitespace().collect();
        if !words.is_empty() {
            let progress = ((t - cap.from) / (cap.to - cap.from).max(0.05)).clamp(0.0, 1.0);
            let active_word = ((progress * words.len() as f64) as usize).min(words.len() - 1);
            let sp_w = c.gpu.measure(" ", &font).0;
            let widths: Vec<f32> = words.iter().map(|w| c.gpu.measure(w, &font).0).collect();
            let total_w: f32 = widths.iter().sum::<f32>() + sp_w * words.len().saturating_sub(1) as f32;
            let pad_x = fs * 0.65;
            let pad_y = fs * 0.34;
            let box_w = (total_w + pad_x * 2.0).min(bounds.w * 0.88);
            let box_h = fs * 1.42 + pad_y * 2.0;
            let r = RectF::new(bounds.cx() - box_w * 0.5, bounds.b() - box_h - bounds.h * 0.055, box_w, box_h);
            c.rrect(r, 8.0, alpha(rgb(0x0c0c0e), 0.88));
            if total_w <= box_w - pad_x * 1.4 {
                let mut wx = r.cx() - total_w * 0.5;
                for (i, (w, ww)) in words.iter().zip(widths.iter()).enumerate() {
                    let ink = if i <= active_word { rgb(0xffffff) } else { alpha(rgb(0xd4d4d8), 0.55) };
                    c.text(w, RectF::new(wx, r.y, *ww + 2.0, r.h), &font, ink, Align::Left);
                    wx += *ww + sp_w;
                }
            } else {
                c.text(&cap.text, r.inset(pad_x * 0.4), &font, rgb(0xffffff), Align::Center);
            }
        }
    }
}

fn draw_overlays(c: &Canvas, dst: RectF, base: &Image, t: f64, overlays: &[Overlay]) {
    for ov in overlays {
        if !ov.whole && (t < ov.from || t > ov.to) {
            continue;
        }
        let col = rgb(ov.color);
        match &ov.kind {
            OverlayKind::Redact => {
                let r = RectF::new(dst.x + ov.rect[0] * dst.w, dst.y + ov.rect[1] * dst.h, ov.rect[2] * dst.w, ov.rect[3] * dst.h);
                c.rrect(r, 4.0, rgb(0x141416));
            }
            OverlayKind::Blur => {
                // Fast pixelate-blur effect using small scaled sample of the source region (zero GPU stall!)
                let sx = (ov.rect[0] * base.w as f32).round() as i32;
                let sy = (ov.rect[1] * base.h as f32).round() as i32;
                let sw = (ov.rect[2] * base.w as f32).round().max(4.0) as i32;
                let sh = (ov.rect[3] * base.h as f32).round().max(4.0) as i32;
                let r = RectF::new(dst.x + ov.rect[0] * dst.w, dst.y + ov.rect[1] * dst.h, ov.rect[2] * dst.w, ov.rect[3] * dst.h);
                let patch = base.crop(Rect::new(sx, sy, sw, sh));
                let pw = (sw / 14).clamp(4, 32);
                let ph = (sh / 14).clamp(4, 32);
                if let Ok(tiny) = patch.scaled(pw, ph) {
                    let clip = c.rrect_geometry(r, 4.0);
                    c.layer(1.0, Some(&clip), || c.image(&tiny, r, 1.0));
                } else {
                    c.rrect(r, 4.0, alpha(rgb(0x18181b), 0.92));
                }
            }
            OverlayKind::Highlight => {
                let r = RectF::new(dst.x + ov.rect[0] * dst.w, dst.y + ov.rect[1] * dst.h, ov.rect[2] * dst.w, ov.rect[3] * dst.h);
                c.rrect(r, 6.0, alpha(col, 0.22));
                c.frame(r, 6.0, (dst.w * 0.003).clamp(2.0, 5.0), col);
            }
            OverlayKind::Arrow => {
                let a = (dst.x + ov.rect[0] * dst.w, dst.y + ov.rect[1] * dst.h);
                let b = (dst.x + ov.rect[2] * dst.w, dst.y + ov.rect[3] * dst.h);
                let sw = (dst.w * 0.004).clamp(2.5, 6.0);
                c.line(a, b, sw, col);
                let ang = (b.1 - a.1).atan2(b.0 - a.0);
                let head = sw * 4.0;
                for side in [-0.52f32, 0.52] {
                    let p = (b.0 - head * (ang + side).cos(), b.1 - head * (ang + side).sin());
                    c.line(b, p, sw, col);
                }
            }
            OverlayKind::Text(text) => {
                if text.trim().is_empty() {
                    continue;
                }
                let fs = (dst.h * 0.034).clamp(13.0, 38.0);
                let font = ui_bold(fs);
                let tw = c.gpu.measure(text, &font).0;
                let r = RectF::new(dst.x + ov.rect[0] * dst.w, dst.y + ov.rect[1] * dst.h, tw + fs * 1.1, fs * 1.65);
                c.rrect(r, 8.0, alpha(rgb(0x141416), 0.84));
                c.frame(r.inset(0.5), 7.5, 1.0, alpha(col, 0.7));
                c.text(text, r, &font, col, Align::Center);
            }
        }
    }
}

// ---- Low-resource, hardware-accelerated export ----

/// Build chained `atempo` filters (FFmpeg requires each `atempo` in 0.5..=2.0).
pub fn atempo_chain(mut speed: f64) -> String {
    let mut parts = vec![];
    while speed > 2.0 {
        parts.push("atempo=2.0".to_string());
        speed /= 2.0;
    }
    while speed < 0.5 {
        parts.push("atempo=0.5".to_string());
        speed *= 2.0;
    }
    if (speed - 1.0).abs() > 0.001 || parts.is_empty() {
        parts.push(format!("atempo={speed:.4}"));
    }
    parts.join(",")
}

fn quality_offset(q: QualityPreset) -> i32 {
    match q {
        QualityPreset::High => -4,
        QualityPreset::Balanced => 0,
        QualityPreset::Small => 6,
    }
}

fn encoder_args_quality(enc: &str, cfg: &Config, alpha: bool, q: QualityPreset) -> Vec<String> {
    let mut args = record::encoder_args(enc, cfg, alpha);
    let off = quality_offset(q);
    if off != 0 {
        for flag in ["-cq", "-crf", "-qp_p", "-global_quality"] {
            if let Some(i) = args.iter().position(|a| a == flag)
                && let Some(val) = args.get_mut(i + 1)
                && let Ok(n) = val.parse::<i32>()
            {
                *val = (n + off).clamp(14, 38).to_string();
            }
        }
    }
    args
}

/// Build the audio track (multi-cut + per-segment speed + volume + voice enhance + fade + music mix)
/// into a temporary AAC/Opus/WAV file so both fast-path and GPU-composited exports share one clean audio graph.
fn build_audio_track(exe: &Path, src: &Path, has_sound: bool, edit: &Edit, out_audio: &Path, out_dur: f64) -> Result<bool> {
    let segs = edit.active_segments();
    let use_voice = has_sound && !edit.mute && edit.volume > 0.01;
    let use_music = edit.music.as_ref().is_some_and(|p| p.is_file()) && edit.music_volume > 0.01;
    if (!use_voice && !use_music) || record::animation(edit.format) {
        return Ok(false);
    }

    let mut c = record::command(exe);
    c.creation_flags(crate::ocr::NO_WINDOW | BELOW_NORMAL);
    let mut fc = String::new();
    let mut music_input_idx = 0usize;

    if use_voice {
        c.arg("-i").arg(src);
        music_input_idx = 1;
        for (i, s) in segs.iter().enumerate() {
            fc.push_str(&format!("[0:a]atrim=start={:.4}:end={:.4},asetpts=PTS-STARTPTS,{}[a{i}];", s.from, s.to, atempo_chain(s.speed)));
        }
        if segs.len() > 1 {
            for i in 0..segs.len() {
                fc.push_str(&format!("[a{i}]"));
            }
            fc.push_str(&format!("concat=n={}:v=0:a=1[v0];", segs.len()));
        } else {
            fc.push_str("[a0]anull[v0];");
        }
        let mut chain = vec![format!("volume={:.3}", edit.volume)];
        if edit.voice_enhance {
            chain.push("highpass=f=80".into());
            chain.push("afftdn=nf=-25".into());
            chain.push("loudnorm=I=-16:TP=-1.5:LRA=11".into());
        }
        if edit.fade_in > 0.05 {
            chain.push(format!("afade=t=in:st=0:d={:.2}", edit.fade_in));
        }
        if edit.fade_out > 0.05 && out_dur > edit.fade_out as f64 {
            chain.push(format!("afade=t=out:st={:.2}:d={:.2}", (out_dur - edit.fade_out as f64).max(0.0), edit.fade_out));
        }
        fc.push_str(&format!("[v0]{}[voice];", chain.join(",")));
    }

    if use_music {
        let mpath = edit.music.as_ref().unwrap();
        c.args(["-stream_loop", "-1", "-i"]).arg(mpath);
        let mut mchain = vec![format!("atrim=0:{out_dur:.4}"), "asetpts=PTS-STARTPTS".into(), format!("volume={:.3}", edit.music_volume)];
        if edit.fade_in > 0.05 {
            mchain.push(format!("afade=t=in:st=0:d={:.2}", edit.fade_in));
        }
        if edit.fade_out > 0.05 && out_dur > edit.fade_out as f64 {
            mchain.push(format!("afade=t=out:st={:.2}:d={:.2}", (out_dur - edit.fade_out as f64).max(0.0), edit.fade_out));
        }
        fc.push_str(&format!("[{music_input_idx}:a]{}[bgm];", mchain.join(",")));
    }

    let final_label = match (use_voice, use_music) {
        (true, true) => {
            fc.push_str("[voice][bgm]amix=inputs=2:duration=first:normalize=0,alimiter=limit=0.95[aout]");
            "[aout]"
        }
        (true, false) => {
            fc.push_str("[voice]alimiter=limit=0.95[aout]");
            "[aout]"
        }
        (false, true) => "[bgm]",
        (false, false) => unreachable!(),
    };

    let codec = if edit.format == Format::Webm { ["-c:a", "libopus", "-b:a", "160k"] } else { ["-c:a", "aac", "-b:a", "192k"] };
    let st = c
        .args(["-filter_complex", &fc, "-map", final_label, "-vn"])
        .args(codec)
        .arg(out_audio)
        .stdin(Stdio::null())
        .status()?;
    if !st.success() {
        bail!("FFmpeg audio processing failed");
    }
    Ok(true)
}

/// Export the edited video using either FFmpeg fast-path (zero frame piping) or WYSIWYG GPU compositor.
pub fn export_video(
    exe: &Path,
    src: &Path,
    src_w: i32,
    src_h: i32,
    src_fps: f64,
    has_sound: bool,
    has_alpha: bool,
    edit: &Edit,
    clicks: &[ClickEvent],
    cursor_trail: &[CursorSample],
    out: &Path,
    tell: &dyn Fn(f32),
) -> Result<()> {
    let mut cfg = Config::load().unwrap_or_default();
    (cfg.record_format, cfg.record_codec) = (edit.format, Codec::Auto);
    let (ow, oh) = edit.output_size(src_w, src_h);
    let alpha = has_alpha && !edit.backdrop.on && record::has_alpha(edit.format);
    let enc = record::pick_encoder(exe, &cfg, ow, oh, alpha)?;
    let animated = record::animation(edit.format);
    let out_dur = edit.output_duration();
    let len = Duration::from_secs_f64(out_dur);
    let segs = edit.active_segments();

    let fps = if animated {
        let cap = if src.extension().is_some_and(|x| x.eq_ignore_ascii_case("gif")) { 30.0 } else { 20.0 };
        edit.fps_out.value(src_fps).min(cap)
    } else {
        edit.fps_out.value(src_fps)
    };

    // Prepare audio track first (fast, ~1-2% of total time).
    let audio_ext = if edit.format == Format::Webm { "ogg" } else { "m4a" };
    let audio_tmp = record::Temp(out.with_extension(format!("audio.{audio_ext}")));
    let has_audio_out = build_audio_track(exe, src, has_sound, edit, &audio_tmp.0, out_dur)?;

    let video_target = if animated { Some(record::Temp(out.with_extension("part.mkv"))) } else { None };
    let enc_out = video_target.as_ref().map_or(out, |t| t.0.as_path());

    if !edit.needs_gpu_export() {
        // Fast native FFmpeg path: zero CPU/GPU frame copying!
        let mut c = record::command(exe);
        c.creation_flags(crate::ocr::NO_WINDOW | BELOW_NORMAL);
        c.arg("-i").arg(src);
        if has_audio_out {
            c.arg("-i").arg(&audio_tmp.0);
        }
        let mut fc = String::new();
        for (i, s) in segs.iter().enumerate() {
            fc.push_str(&format!("[0:v]trim=start={:.4}:end={:.4},setpts=(PTS-STARTPTS)/{:.4}[v{i}];", s.from, s.to, s.speed));
        }
        if segs.len() > 1 {
            for i in 0..segs.len() {
                fc.push_str(&format!("[v{i}]"));
            }
            fc.push_str(&format!("concat=n={}:v=1:a=0,", segs.len()));
        } else {
            fc.push_str("[v0]");
        }
        fc.push_str(&format!("scale={ow}:{oh},fps={fps:.3}[vout]"));
        c.args(["-filter_complex", &fc, "-map", "[vout]"]);
        if has_audio_out {
            c.args(["-map", "1:a", "-c:a", "copy", "-shortest"]);
        } else {
            c.arg("-an");
        }
        c.args(encoder_args_quality(&enc, &cfg, alpha, edit.quality));
        if !animated {
            return record::track_progress(c.args(record::container_args(edit.format, &enc)).arg(enc_out), len, tell);
        }
        record::track_progress(c.arg(enc_out), len, &|p| tell(p * 0.4))?;
        return record::animate(exe, enc_out, out, &cfg, len, &|p| tell(0.4 + p * 0.6));
    }

    // WYSIWYG Direct2D GPU compositing path (pipes rendered frames straight to hardware FFmpeg!)
    let mut enc_cmd = record::command(exe);
    enc_cmd.creation_flags(crate::ocr::NO_WINDOW | BELOW_NORMAL);
    enc_cmd.args(["-f", "rawvideo", "-pix_fmt", "bgra", "-s", &format!("{ow}x{oh}"), "-r", &format!("{fps:.3}"), "-i", "-"]);
    if has_audio_out {
        enc_cmd.arg("-i").arg(&audio_tmp.0);
    }
    enc_cmd.args(["-map", "0:v"]);
    if has_audio_out {
        enc_cmd.args(["-map", "1:a", "-c:a", "copy", "-shortest"]);
    } else {
        enc_cmd.arg("-an");
    }
    enc_cmd.args(encoder_args_quality(&enc, &cfg, alpha, edit.quality));
    if !animated {
        enc_cmd.args(record::container_args(edit.format, &enc));
    }
    let mut writer = enc_cmd.arg(enc_out).stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().context("Cannot start FFmpeg encoder")?;
    let mut pipe = writer.stdin.take().unwrap();

    let total_frames = (out_dur * fps).ceil().max(1.0) as usize;
    let mut written = 0usize;
    let cache = Cache::default();
    let cam_path = edit.has_cam().then(|| edit.cam.path.clone()).flatten();

    // Decode each active segment sequentially at exact output frame rate -> low memory, 100% synced!
    for seg in &segs {
        let seg_out_dur = (seg.to - seg.from) / seg.speed;
        let seg_frames = (seg_out_dur * fps).round().max(1.0) as usize;
        let vf = format!("setpts=(PTS-STARTPTS)/{:.4},fps={fps:.3},scale={src_w}:{src_h}", seg.speed);
        let mut dec = Command::new(exe)
            .creation_flags(crate::ocr::NO_WINDOW | BELOW_NORMAL)
            .args(["-hide_banner", "-loglevel", "error", "-ss", &format!("{:.4}", seg.from), "-t", &format!("{:.4}", seg.to - seg.from), "-i"])
            .arg(src)
            .args(["-an", "-vf", &vf, "-pix_fmt", "bgra", "-f", "rawvideo", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut dec_out = dec.stdout.take().unwrap();

        // Synced camera decoder for this segment (only if camera is visible in this segment!)
        let mut cam_dec = if let (Some(cp), true) = (&cam_path, seg.cam != CamLayout::Hidden) {
            let (cw, ch) = if edit.cam.meta.shape == CameraShape::Phone && seg.cam == CamLayout::Bubble { (360i32, 640i32) } else { (480i32, 360i32) };
            let c = Command::new(exe)
                .creation_flags(crate::ocr::NO_WINDOW | BELOW_NORMAL)
                .args(["-hide_banner", "-loglevel", "error", "-ss", &format!("{:.4}", seg.from), "-t", &format!("{:.4}", seg.to - seg.from), "-i"])
                .arg(cp)
                .args(["-an", "-vf", &format!("setpts=(PTS-STARTPTS)/{:.4},fps={fps:.3},scale={cw}:{ch}:force_original_aspect_ratio=increase,crop={cw}:{ch}", seg.speed), "-pix_fmt", "bgra", "-f", "rawvideo", "-"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok();
            c.map(|mut child| {
                let st = child.stdout.take().unwrap();
                (child, st, cw, ch, vec![0u8; cw as usize * ch as usize * 4], None::<Image>)
            })
        } else {
            None
        };

        let mut buf = vec![0u8; src_w as usize * src_h as usize * 4];
        for i in 0..seg_frames {
            if dec_out.read_exact(&mut buf).is_err() {
                break;
            }
            let base = Image::new(src_w, src_h, buf.clone());
            let cam_frame = if let Some((_, ref mut cst, cw, ch, ref mut cbuf, ref mut last_cam)) = cam_dec {
                if cst.read_exact(cbuf).is_ok() {
                    *last_cam = Some(Image::new(cw, ch, cbuf.clone()));
                }
                last_cam.as_ref()
            } else {
                None
            };
            let src_t = seg.from + (i as f64 / fps) * seg.speed;
            let rendered = gpu().render(ow, oh, None, |c| {
                compose_frame(c, RectF::new(0.0, 0.0, ow as f32, oh as f32), &base, cam_frame, clicks, cursor_trail, src_t, edit, &cache);
            })?;
            if pipe.write_all(&rendered.px).is_err() {
                break;
            }
            written += 1;
            let frac = (written as f32 / total_frames as f32).clamp(0.0, 1.0);
            tell(if animated { frac * 0.5 } else { frac });
        }
        let _ = dec.kill();
        let _ = dec.wait();
        if let Some((mut ch, ..)) = cam_dec {
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }

    drop(pipe);
    let mut err_s = String::new();
    if let Some(mut se) = writer.stderr.take() {
        let _ = se.read_to_string(&mut err_s);
    }
    let st = writer.wait()?;
    if !st.success() {
        bail!("FFmpeg export failed: {}", err_s.trim().lines().last().unwrap_or("unknown error"));
    }
    if animated {
        return record::animate(exe, enc_out, out, &cfg, len, &|p| tell(0.5 + p * 0.5));
    }
    Ok(())
}
