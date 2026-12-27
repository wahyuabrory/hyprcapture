//! Screen recording: frames go to an FFmpeg child, sound goes to temporary tracks, and a last step joins them.
use crate::audio::{Input, Track};
use crate::capture::*;
use crate::config::*;
use crate::gfx::*;
use crate::i18n::tr;
use crate::img::{Image, Rect};
use crate::ui::*;
use crate::win::*;
use crate::{output, thumb};
use anyhow::{Context, Result, bail};
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, ReleaseCapture, SetCapture, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

pub enum Target {
    Area(Rect),
    Window(WindowInfo),
}
pub struct Job {
    pub target: Target,
    pub cfg: Config,
    pub meta: Meta,
    pub mode: Mode,
}

// ---- state for the command line and the interface ----
#[derive(Clone)]
struct Now {
    phase: &'static str,
    backend: &'static str,
    output: PathBuf,
    started: String,
    from: Instant,
    /// Accumulated active (non-paused) elapsed time before the latest resume/pause.
    active_base: Duration,
    /// Fixed after the last frame.
    length: Option<Duration>,
    mode: Mode,
    format: Format,
    has_cam: bool,
}
impl Now {
    fn elapsed(&self) -> Duration {
        if let Some(l) = self.length {
            return l;
        }
        if PAUSED.load(Ordering::Relaxed) {
            self.active_base
        } else {
            self.active_base + self.from.elapsed()
        }
    }
}
static NOW: Mutex<Option<Now>> = Mutex::new(None);
static STOP: AtomicBool = AtomicBool::new(false);
static PAUSED: AtomicBool = AtomicBool::new(false);
static DISCARD: AtomicBool = AtomicBool::new(false);
static CAM_SHOWN: AtomicBool = AtomicBool::new(true);

pub fn active() -> bool {
    NOW.lock().unwrap().as_ref().is_some_and(|n| n.phase == "recording")
}
pub fn stop() {
    STOP.store(true, Ordering::Relaxed);
}
pub fn discard() {
    DISCARD.store(true, Ordering::Relaxed);
    STOP.store(true, Ordering::Relaxed);
}
pub fn toggle_pause() {
    let mut guard = NOW.lock().unwrap();
    let Some(n) = guard.as_mut() else { return };
    if n.phase != "recording" {
        return;
    }
    let was = PAUSED.load(Ordering::Relaxed);
    if !was {
        n.active_base += n.from.elapsed();
        PAUSED.store(true, Ordering::Relaxed);
    } else {
        n.from = Instant::now();
        PAUSED.store(false, Ordering::Relaxed);
    }
}
pub fn toggle_cam_bubble() {
    let next = !CAM_SHOWN.load(Ordering::Relaxed);
    CAM_SHOWN.store(next, Ordering::Relaxed);
    crate::camera::set_bubble_visible(next);
}
/// Used before the program ends. It limits the wait to 20 s.
pub fn stop_and_wait() {
    stop();
    let end = Instant::now() + Duration::from_secs(20);
    while NOW.lock().unwrap().is_some() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(30));
    }
}
pub fn state() -> String {
    let n = NOW.lock().unwrap().clone();
    let v = match n {
        Some(n) => {
            let t = n.elapsed();
            serde_json::json!({ "version": 1, "active": n.phase == "recording", "paused": PAUSED.load(Ordering::Relaxed), "phase": n.phase, "backend": n.backend, "output": n.output.to_string_lossy(),
                "elapsed": t.as_millis() as f64 / 1000.0, "elapsedMs": t.as_millis() as u64, "startedAt": n.started, "mode": n.mode.key(), "format": n.format.key() })
        }
        None => serde_json::json!({ "version": 1, "active": false, "paused": false, "phase": "inactive", "backend": "", "output": "", "elapsed": 0, "elapsedMs": 0, "startedAt": "", "mode": "", "format": "" }),
    };
    v.to_string()
}

/// Classifies the live Windows OS cursor handle into semantic Recordly-style shapes.
struct CursorClassifier {
    hand: isize,
    ibeam: isize,
    cross: isize,
    we: isize,
    ns: isize,
    nwse: isize,
    nesw: isize,
    all: isize,
}
impl CursorClassifier {
    fn new() -> Self {
        let load = |id| unsafe { LoadCursorW(None, id).map_or(0, |h| h.0 as isize) };
        Self {
            hand: load(IDC_HAND),
            ibeam: load(IDC_IBEAM),
            cross: load(IDC_CROSS),
            we: load(IDC_SIZEWE),
            ns: load(IDC_SIZENS),
            nwse: load(IDC_SIZENWSE),
            nesw: load(IDC_SIZENESW),
            all: load(IDC_SIZEALL),
        }
    }
    fn current(&self) -> crate::camera::CursorKind {
        use crate::camera::CursorKind;
        let mut ci = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        if unsafe { GetCursorInfo(&mut ci) }.is_err() || (ci.flags.0 & CURSOR_SHOWING.0) == 0 {
            return CursorKind::Arrow;
        }
        let h = ci.hCursor.0 as isize;
        if h == 0 {
            return CursorKind::Arrow;
        }
        if h == self.hand {
            CursorKind::Pointer
        } else if h == self.ibeam {
            CursorKind::Text
        } else if h == self.cross {
            CursorKind::Crosshair
        } else if h == self.we {
            CursorKind::ResizeEw
        } else if h == self.ns {
            CursorKind::ResizeNs
        } else if h == self.nwse {
            CursorKind::ResizeNwse
        } else if h == self.nesw {
            CursorKind::ResizeNesw
        } else if h == self.all {
            CursorKind::Move
        } else {
            CursorKind::Arrow
        }
    }
}

// ---- formats ----
pub fn has_alpha(f: Format) -> bool {
    !matches!(f, Format::Mp4)
}
pub fn animation(f: Format) -> bool {
    matches!(f, Format::Gif | Format::Apng | Format::Webp)
}
fn wants_alpha(c: &Config, window: bool) -> bool {
    window && (c.window_background == WindowBg::Transparent || c.record_solid_alpha && has_alpha(c.record_format) && c.window_background != WindowBg::Real)
}
/// Why these settings cannot record, in words for the toolbar.
pub fn problem(c: &Config, window: bool) -> Option<String> {
    use Codec::*;
    let ok = match c.record_format {
        Format::Mp4 => matches!(c.record_codec, Auto | H264 | H265 | Av1),
        Format::Mov => matches!(c.record_codec, Auto | H264 | H265),
        Format::Webm => matches!(c.record_codec, Auto | Vp9 | Av1),
        _ => true,
    };
    if ffmpeg(c).is_none() {
        return Some(tr("FFmpeg is not installed. Run: winget install Gyan.FFmpeg"));
    }
    if !ok {
        return Some(format!("{} {} {}", c.record_format.key(), tr("cannot store"), c.record_codec.key()));
    }
    if window && c.window_background == WindowBg::Transparent {
        if !has_alpha(c.record_format) {
            return Some(tr("This format cannot store transparency"));
        }
        if !animation(c.record_format) && !matches!((c.record_format, c.record_codec), (_, Auto) | (_, Vp9) | (_, Ffv1)) {
            return Some(tr("This codec cannot store transparency"));
        }
    }
    None
}
pub fn ffmpeg(c: &Config) -> Option<PathBuf> {
    if !c.ffmpeg.is_empty() {
        return Some(expand(&c.ffmpeg)).filter(|p| p.is_file());
    }
    static FOUND: Mutex<Option<PathBuf>> = Mutex::new(None);
    let mut f = FOUND.lock().unwrap();
    if f.is_none() {
        let own = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf()));
        *f = own.into_iter().chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())).map(|d| d.join("ffmpeg.exe")).find(|p| p.is_file());
    }
    f.clone()
}
pub fn command(exe: &Path) -> Command {
    let mut c = Command::new(exe);
    c.creation_flags(crate::ocr::NO_WINDOW).args(["-hide_banner", "-loglevel", "error", "-nostats", "-y"]);
    c
}
/// Encoder names from the best to the last choice.
fn candidates(c: Codec, w: i32, h: i32) -> &'static [&'static str] {
    match c {
        Codec::Auto if w.max(h) > 4096 => &["hevc_nvenc", "hevc_amf", "hevc_qsv", "libx264"],
        Codec::Auto | Codec::H264 => &["h264_nvenc", "h264_amf", "h264_qsv", "libx264"],
        Codec::H265 => &["hevc_nvenc", "hevc_amf", "hevc_qsv", "libx265"],
        Codec::Av1 => &["av1_nvenc", "av1_amf", "av1_qsv", "libsvtav1", "libaom-av1"],
        Codec::Vp9 => &["libvpx-vp9"],
        Codec::Ffv1 => &["ffv1"],
    }
}
pub fn encoder_args(e: &str, cfg: &Config, alpha: bool) -> Vec<String> {
    let s = |v: &str| v.split(' ').map(String::from).collect::<Vec<_>>();
    let mut a = s(match e {
        "h264_nvenc" | "hevc_nvenc" | "av1_nvenc" => "-preset p4 -rc vbr -cq 22 -b:v 0 -pix_fmt yuv420p",
        "h264_amf" | "hevc_amf" | "av1_amf" => "-quality balanced -rc cqp -qp_i 20 -qp_p 22 -pix_fmt yuv420p",
        "h264_qsv" | "hevc_qsv" | "av1_qsv" => "-global_quality 22 -pix_fmt nv12",
        "libx264" | "libx265" => "-crf 20 -pix_fmt yuv420p",
        "libsvtav1" => "-preset 9 -crf 30 -pix_fmt yuv420p",
        "libaom-av1" => "-cpu-used 8 -usage realtime -crf 30 -b:v 0 -pix_fmt yuv420p",
        "libvpx-vp9" if alpha => "-deadline realtime -cpu-used 6 -row-mt 1 -crf 28 -b:v 0 -auto-alt-ref 0 -pix_fmt yuva420p",
        "libvpx-vp9" => "-deadline realtime -cpu-used 6 -row-mt 1 -crf 28 -b:v 0 -pix_fmt yuv420p",
        "prores_ks" => "-profile:v 4444 -pix_fmt yuva444p10le",
        _ if alpha => "-pix_fmt bgra",
        _ => "-pix_fmt bgr0",
    });
    if e.starts_with("libx26") && !cfg.record_preset.is_empty() {
        a.extend(["-preset".into(), cfg.record_preset.clone()]);
    }
    let mut v = vec!["-c:v".to_string(), e.to_string()];
    v.append(&mut a);
    v
}
/// Try each encoder at the true size, because hardware has size limits.
pub fn pick_encoder(exe: &Path, cfg: &Config, w: i32, h: i32, alpha: bool) -> Result<String> {
    if animation(cfg.record_format) {
        return Ok("ffv1".into());
    }
    if alpha {
        return Ok(match (cfg.record_format, cfg.record_codec) {
            (_, Codec::Vp9) | (Format::Webm, _) => "libvpx-vp9",
            (Format::Mov, _) => "prores_ks",
            _ => "ffv1",
        }
        .into());
    }
    static KNOWN: Mutex<Option<HashMap<(String, i32, i32), bool>>> = Mutex::new(None);
    let codec = if cfg.record_format == Format::Webm && cfg.record_codec == Codec::Auto { Codec::Vp9 } else { cfg.record_codec };
    let mut why = String::new();
    for e in candidates(codec, w, h) {
        let key = (e.to_string(), w, h);
        let known = KNOWN.lock().unwrap().get_or_insert_default().get(&key).copied();
        let ok = match known {
            Some(k) => k,
            None => {
                let o = command(exe)
                    .args(["-f", "lavfi", "-i", &format!("color=black:s={w}x{h}:r=30"), "-frames:v", "2"])
                    .args(encoder_args(e, cfg, false))
                    .args(["-f", "null", "-"])
                    .stdin(Stdio::null())
                    .output()?;
                if !o.status.success() {
                    why = String::from_utf8_lossy(&o.stderr).lines().next().unwrap_or("").to_string();
                }
                KNOWN.lock().unwrap().get_or_insert_default().insert(key, o.status.success());
                o.status.success()
            }
        };
        if ok {
            return Ok(e.to_string());
        }
    }
    bail!("{} {}. {why}", tr("FFmpeg has no encoder that works for"), codec.key())
}

// ---- frames ----
enum Frames {
    Screens { list: Vec<(Stream, Rect, (i32, i32))> },
    Window { s: Stream, bg: [u8; 4], radius: f32, edge: i32 },
}
struct Grabber {
    from: Frames,
    w: i32,
    h: i32,
    buf: Vec<u8>,
    seen: bool,
}
impl Grabber {
    fn new(t: &Target, cfg: &Config) -> Result<Grabber> {
        let visible = |r: Rect| -> Result<Grabber> {
            let (w, h) = (r.w & !1, r.h & !1);
            let r = Rect::new(r.x, r.y, w, h);
            let mut list = vec![];
            for m in monitors() {
                let i = m.rect.intersect(&r);
                if !i.empty() {
                    list.push((Stream::new(Source::Monitor(m.handle), cfg.include_cursor, None)?, i.offset(-m.rect.x, -m.rect.y), (i.x - r.x, i.y - r.y)));
                }
            }
            if list.is_empty() || w < 2 || h < 2 {
                bail!("The area is not on a screen");
            }
            Ok(Grabber { from: Frames::Screens { list }, w, h, buf: vec![0; w as usize * h as usize * 4], seen: false })
        };
        match t {
            Target::Area(r) => visible(*r),
            Target::Window(i) if cfg.record_window_backend == Backend::Visible || cfg.window_background == WindowBg::Real => visible(i.rect),
            Target::Window(i) => {
                let s = Stream::new(Source::Window(i.hwnd), cfg.include_cursor, None)?;
                let edge = if cfg.window_border == Decoration::Remove && !i.fullscreen { 1 } else { 0 };
                let (w, h) = ((i.rect.w - edge * 2) & !1, (i.rect.h - edge * 2) & !1);
                let bg = match cfg.window_background {
                    _ if wants_alpha(cfg, true) => [0; 4],
                    WindowBg::White => [255; 4],
                    WindowBg::FollowSystem if !system_dark() => [255; 4],
                    _ => [0, 0, 0, 255],
                };
                let mut buf = vec![0; w as usize * h as usize * 4];
                buf.chunks_exact_mut(4).for_each(|p| p.copy_from_slice(&bg));
                Ok(Grabber { from: Frames::Window { s, bg, radius: (i.radius - edge as f32).max(0.0), edge }, w, h, buf, seen: false })
            }
        }
    }
    /// Update the frame. False when the target is gone.
    fn next(&mut self, wait: Duration) -> Result<bool> {
        let (w, h) = (self.w, self.h);
        match &mut self.from {
            Frames::Screens { list } => {
                let n = list.len();
                for (s, crop, at) in list {
                    if s.closed.try_recv().is_ok() {
                        return Ok(false);
                    }
                    if let Some(i) = s.next(wait / n as u32, Some(*crop))? {
                        copy(&mut self.buf, w, &i, *at, (0, 0));
                        self.seen = true;
                    }
                }
            }
            Frames::Window { s, bg, radius, edge } => {
                if s.closed.try_recv().is_ok() {
                    return Ok(false);
                }
                if let Some(i) = s.next(wait, None)? {
                    self.seen = true;
                    if i.w - *edge * 2 < w || i.h - *edge * 2 < h {
                        self.buf.chunks_exact_mut(4).for_each(|p| p.copy_from_slice(bg));
                    }
                    copy(&mut self.buf, w, &i, (0, 0), (*edge, *edge));
                    let (cw, ch) = ((i.w - *edge * 2).min(w), (i.h - *edge * 2).min(h));
                    corners(&mut self.buf, w, (cw, ch), *radius, *bg);
                }
            }
        }
        Ok(true)
    }
}
fn copy(out: &mut [u8], w: i32, i: &Image, at: (i32, i32), skip: (i32, i32)) {
    let h = out.len() as i32 / 4 / w;
    let cw = (i.w - skip.0 * 2).min(w - at.0).max(0) as usize * 4;
    for y in 0..(i.h - skip.1 * 2).min(h - at.1).max(0) {
        let s = (((y + skip.1) * i.w + skip.0) * 4) as usize;
        let d = (((y + at.1) * w + at.0) * 4) as usize;
        out[d..d + cw].copy_from_slice(&i.px[s..s + cw]);
    }
}
/// Round the window corners and show the background there.
fn corners(out: &mut [u8], w: i32, size: (i32, i32), rad: f32, bg: [u8; 4]) {
    let n = rad.ceil() as i32;
    if n < 1 || size.0 < n * 2 || size.1 < n * 2 {
        return;
    }
    for y in 0..n {
        for x in 0..n {
            let d = (rad - x as f32 - 0.5).hypot(rad - y as f32 - 0.5);
            let a = (rad - d + 0.5).clamp(0.0, 1.0);
            if a >= 1.0 {
                continue;
            }
            for (px, py) in [(x, y), (size.0 - 1 - x, y), (x, size.1 - 1 - y), (size.0 - 1 - x, size.1 - 1 - y)] {
                let p = &mut out[((py * w + px) * 4) as usize..][..4];
                if bg[3] == 0 {
                    // FFmpeg reads straight alpha, so the colour stays.
                    p[3] = (a * 255.0) as u8;
                } else {
                    (0..3).for_each(|c| p[c] = (p[c] as f32 * a + bg[c] as f32 * (1.0 - a)) as u8);
                }
            }
        }
    }
}

// ---- run ----
pub fn start(job: Job) {
    if NOW.lock().unwrap().is_some() {
        return;
    }
    let area = match &job.target {
        Target::Area(r) => *r,
        Target::Window(w) => w.rect,
    };
    STOP.store(false, Ordering::Relaxed);
    PAUSED.store(false, Ordering::Relaxed);
    DISCARD.store(false, Ordering::Relaxed);
    CAM_SHOWN.store(true, Ordering::Relaxed);
    let has_cam = !animation(job.cfg.record_format) && !job.cfg.record_camera.is_empty() && job.cfg.record_camera != "off";
    let cam_anchor = if has_cam { crate::camera::bubble_initial_rect(area, &job.cfg).map(|x| x.0) } else { None };
    let panel = Panel::open(area, job.cfg.record_countdown_seconds, matches!(job.target, Target::Area(_)), cam_anchor, has_cam);
    let ui = Remote::new();
    crate::gfx::work(move || {
        let r = run(&job, area, ui);
        *NOW.lock().unwrap() = None;
        PAUSED.store(false, Ordering::Relaxed);
        DISCARD.store(false, Ordering::Relaxed);
        ui.run(move || {
            if let Some(p) = panel {
                Panel::close(p);
            }
            crate::set_tray("HyprCapture");
        });
        if let Err(e) = r {
            crate::log(&format!("recording: {e:#}"));
            output::toast(&tr("Recording failed"), &format!("{e:#}"), None);
        }
    });
}
fn iso_now() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetSystemTime() };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}
/// Temporary files that go away with this value.
pub struct Temp(pub PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
fn check(mut c: Child, what: &str) -> Result<()> {
    let mut e = String::new();
    if let Some(mut s) = c.stderr.take() {
        let _ = s.read_to_string(&mut e);
    }
    let s = c.wait()?;
    if !s.success() {
        bail!("FFmpeg ({what}): {}", e.trim().lines().last().unwrap_or("unknown error"));
    }
    Ok(())
}
fn inputs(job: &Job) -> Vec<(bool, Input)> {
    let c = &job.cfg;
    let system = || {
        (false, match (c.record_audio_output.as_str(), &job.target) {
            ("auto", Target::Window(w)) => Input::Program(w.pid),
            ("auto" | "default" | "", _) => Input::Output(String::new()),
            (id, _) => Input::Output(id.into()),
        })
    };
    let mic = || {
        let id = if c.record_audio_input == "default" { String::new() } else { c.record_audio_input.clone() };
        let aec = c.record_audio_echo_cancellation == 1 || c.record_audio_echo_cancellation == -1 && c.record_audio == Sound::Mix;
        (true, Input::Mic(id, aec))
    };
    match c.record_audio {
        Sound::Off => vec![],
        Sound::System => vec![system()],
        Sound::Microphone => vec![mic()],
        Sound::Mix => vec![system(), mic()],
    }
}
/// FFmpeg filter that joins the tracks. Track inputs start at number 1.
fn mix(c: &Config, mics: &[bool]) -> String {
    let gain = |db: i32| if db <= -61 { "volume=0".to_string() } else { format!("volume={db}dB") };
    let one = |i: usize, mic: bool| format!("[{}:a]{}", i + 1, gain(if mic { c.record_audio_mic_gain } else { c.record_audio_system_gain }));
    match mics {
        [mic] => format!("{},alimiter=limit=0.95[a]", one(0, *mic)),
        _ => match c.record_audio_mix {
            MixPreset::Manual => format!("{}[s];{}[m];[s][m]amix=inputs=2:duration=longest:normalize=0,alimiter=limit=0.95[a]", one(0, false), one(1, true)),
            MixPreset::AutoBalance => "[1:a]dynaudnorm=f=250:g=15:p=0.7[s];[2:a]highpass=f=80,dynaudnorm=f=250:g=15:p=0.8[m];[s][m]amix=inputs=2:duration=longest:normalize=0,alimiter=limit=0.95[a]".into(),
            MixPreset::VoicePriority => "[2:a]highpass=f=80,dynaudnorm=f=250:g=15:p=0.85,asplit[m][k];[1:a][k]sidechaincompress=threshold=0.03:ratio=8:attack=20:release=400[s];[s][m]amix=inputs=2:duration=longest:normalize=0,alimiter=limit=0.95[a]".into(),
        },
    }
}
fn run(job: &Job, area: Rect, ui: Remote) -> Result<()> {
    let cfg = &job.cfg;
    let exe = ffmpeg(cfg).context("FFmpeg is not installed")?;
    let window = matches!(job.target, Target::Window(_));
    let alpha = wants_alpha(cfg, window);
    let mut g = Grabber::new(&job.target, cfg)?;
    let (w, h) = (g.w, g.h);
    let enc = pick_encoder(&exe, cfg, w, h, alpha)?;
    let ext = if cfg.record_format == Format::Apng { "png" } else { cfg.record_format.key() };
    let out = output_path(&cfg.record_save_dir, &cfg.record_filename_template, ext, &job.meta);
    std::fs::create_dir_all(out.parent().context("no folder")?)?;

    // Wait for the countdown, which runs in the panel.
    let end = Instant::now() + Duration::from_secs(cfg.record_countdown_seconds as u64);
    while Instant::now() < end {
        if STOP.load(Ordering::Relaxed) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    let paused_flag = Arc::new(AtomicBool::new(false));
    let part = |n: &str| Temp(out.with_file_name(format!(".{}.{n}", out.file_stem().unwrap_or_default().to_string_lossy())));
    let mut tracks = vec![];
    if !animation(cfg.record_format) {
        for (mic, i) in inputs(job) {
            let t = part(if mic { "mic.f32" } else { "system.f32" });
            let (track, begin) = Track::start(i, t.0.clone(), paused_flag.clone()).with_context(|| tr(if mic { "Microphone" } else { "System sound" }))?;
            tracks.push((mic, t, track, begin));
        }
    }
    let join = !tracks.is_empty() || animation(cfg.record_format);
    let video = join.then(|| part("video.mkv"));
    let target = video.as_ref().map_or(out.as_path(), |t| t.0.as_path());

    // The first frame, for the thumbnail and so that the file does not start black.
    let t = Instant::now();
    while !g.seen && t.elapsed() < Duration::from_secs(2) {
        g.next(Duration::from_millis(100))?;
    }
    if !g.seen {
        bail!("Windows sent no picture for this target");
    }
    let first = Image::new(w, h, g.buf.clone());

    let fps = cfg.record_fps;
    let mut c = command(&exe);
    c.args(["-f", "rawvideo", "-pix_fmt", "bgra", "-s", &format!("{w}x{h}"), "-r", &fps.to_string(), "-i", "-"]);
    if enc != "ffv1" && enc != "prores_ks" {
        c.args(["-vf", "scale=out_color_matrix=bt709:out_range=tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "iec61966-2-1", "-color_range", "tv"]);
    }
    c.args(encoder_args(&enc, cfg, alpha));
    if !join {
        c.args(container_args(cfg.record_format, &enc));
    }
    let mut ff = c.arg(target).stdin(Stdio::piped()).stderr(Stdio::piped()).spawn().context("Cannot start FFmpeg")?;
    let mut pipe = ff.stdin.take().unwrap();

    let t0 = crate::audio::clock();
    let from = Instant::now();
    for t in &tracks {
        let _ = t.3.send(t0);
    }
    let cam = if !animation(cfg.record_format) && !cfg.record_camera.is_empty() && cfg.record_camera != "off" {
        match crate::camera::CamRecorder::start(exe.clone(), cfg.record_camera.clone(), area, &out, cfg, ui, paused_flag.clone()) {
            Ok(c) => Some(c),
            Err(e) => {
                crate::log(&format!("camera start: {e:#}"));
                None
            }
        }
    } else {
        None
    };
    *NOW.lock().unwrap() = Some(Now {
        phase: "recording",
        backend: if matches!(g.from, Frames::Window { .. }) { "compositor" } else { "visible" },
        output: out.clone(),
        started: iso_now(),
        from,
        active_base: Duration::ZERO,
        length: None,
        mode: job.mode,
        format: cfg.record_format,
        has_cam: cam.is_some(),
    });
    ui.run(|| crate::set_tray(&format!("HyprCapture: {}", tr("recording"))));

    let max = if cfg.record_max_seconds > 0 { Some(Duration::from_secs(cfg.record_max_seconds as u64)) } else { None };
    let mut n = 0u64;
    let mut broken = false;
    let mut paused_total = Duration::ZERO;
    let mut pause_from: Option<Instant> = None;
    let mut clicks: Vec<crate::camera::ClickEvent> = vec![];
    let mut cursor_trail: Vec<crate::camera::CursorSample> = vec![];
    let cursor_cls = CursorClassifier::new();
    let mut lbtn_down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0;
    'all: while !STOP.load(Ordering::Relaxed) {
        let is_paused = PAUSED.load(Ordering::Relaxed);
        paused_flag.store(is_paused, Ordering::Relaxed);
        if is_paused {
            pause_from.get_or_insert_with(Instant::now);
            let _ = g.next(Duration::ZERO);
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        if let Some(pf) = pause_from.take() {
            paused_total += pf.elapsed();
        }
        let elapsed = from.elapsed().saturating_sub(paused_total);
        if max.is_some_and(|m| elapsed >= m) {
            break;
        }
        if cfg.record_track_clicks && !animation(cfg.record_format) {
            let down = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } < 0;
            let cp = cursor_pos();
            let now_t = elapsed.as_secs_f64();
            if area.has(cp.0, cp.1) {
                let nx = ((cp.0 - area.x) as f32 / area.w.max(1) as f32).clamp(0.0, 1.0);
                let ny = ((cp.1 - area.y) as f32 / area.h.max(1) as f32).clamp(0.0, 1.0);
                let kind = cursor_cls.current();
                let should_push = cursor_trail.last().is_none_or(|l| now_t - l.t >= 0.015 || (nx - l.x).hypot(ny - l.y) > 0.002 || l.down != down || l.kind != kind);
                if should_push {
                    cursor_trail.push(crate::camera::CursorSample { t: now_t, x: nx, y: ny, down, kind });
                }
                if down && !lbtn_down {
                    clicks.push(crate::camera::ClickEvent { t: now_t, x: nx, y: ny });
                }
            }
            lbtn_down = down;
        }
        let due = elapsed.as_nanos() as u64 * fps as u64 / 1_000_000_000 + 1;
        if n >= due {
            let next = Duration::from_nanos(n * 1_000_000_000 / fps as u64);
            let wait = next.saturating_sub(elapsed).min(Duration::from_millis(20));
            std::thread::sleep(wait);
            continue;
        }
        if !g.next(Duration::ZERO)? {
            break;
        }
        // A slow encoder gets the same frame again, so the clock stays right.
        while n < due {
            if pipe.write_all(&g.buf).is_err() {
                broken = true;
                break 'all;
            }
            n += 1;
            if STOP.load(Ordering::Relaxed) || PAUSED.load(Ordering::Relaxed) {
                break;
            }
        }
    }
    if let Some(pf) = pause_from.take() {
        paused_total += pf.elapsed();
    }
    let length = from.elapsed().saturating_sub(paused_total);
    let discarded = DISCARD.load(Ordering::Relaxed);
    drop(pipe);
    drop(g);
    if let Some(c) = cam {
        c.finish(discarded);
    }
    if discarded {
        ui.run(Panel::hide_all);
        for (_, _, track, _) in tracks {
            let _ = track.finish();
        }
        let _ = ff.kill();
        let _ = ff.wait();
        let _ = std::fs::remove_file(&out);
        if cfg.screenshot_notification {
            output::toast(&tr("Recording discarded"), &tr("No file was saved"), None);
        }
        return Ok(());
    }
    if !clicks.is_empty()
        && let Ok(json) = serde_json::to_string(&clicks)
    {
        let _ = std::fs::write(crate::camera::sidecar_clicks(&out), json);
    }
    if !cursor_trail.is_empty()
        && let Ok(json) = serde_json::to_string(&cursor_trail)
    {
        let _ = std::fs::write(crate::camera::sidecar_cursor(&out), json);
    }
    if let Some(s) = NOW.lock().unwrap().as_mut() {
        s.phase = "finalizing";
        s.length = Some(length);
    }
    let mode = job.mode;
    let show = cfg.show_thumbnail;
    let handle = Arc::new(std::sync::atomic::AtomicIsize::new(0));
    let progress = {
        let handle = handle.clone();
        move |p: Option<thumb::Progress>| {
            let h = handle.clone();
            ui.run(move || thumb::progress(h.load(Ordering::Relaxed), p))
        }
    };
    if show {
        let (first, out, cfg, h) = (first.clone(), out.clone(), cfg.clone(), handle.clone());
        let at = (area.x + area.w / 2, area.y + area.h / 2);
        ui.run(move || {
            Panel::hide_all();
            h.store(thumb::show_video(first, out, at, cfg, Some(thumb::Progress::Unknown)), Ordering::Relaxed)
        });
    } else {
        ui.run(Panel::hide_all);
    }
    let r = (|| {
        let mut files = vec![];
        for (mic, t, track, _) in tracks {
            track.finish()?;
            files.push((mic, t));
        }
        check(ff, &enc)?;
        if broken {
            bail!("FFmpeg stopped too early");
        }
        if let Some(v) = &video {
            if animation(cfg.record_format) {
                animate(&exe, &v.0, &out, cfg, length, &|p| progress(Some(thumb::Progress::Part(p))))?;
            } else {
                let mut c = command(&exe);
                c.arg("-i").arg(&v.0);
                for (_, t) in &files {
                    c.args(["-f", "f32le", "-ar", "48000", "-ac", "2", "-i"]).arg(&t.0);
                }
                let mics: Vec<bool> = files.iter().map(|f| f.0).collect();
                let sound: &[&str] = if cfg.record_format == Format::Webm { &["-c:a", "libopus", "-b:a", "160k"] } else { &["-c:a", "aac", "-b:a", "192k"] };
                c.args(["-filter_complex", &mix(cfg, &mics), "-map", "0:v", "-map", "[a]", "-c:v", "copy"]).args(sound).args(container_args(cfg.record_format, &enc));
                track_progress(c.arg("-shortest").arg(&out), length, &|p| progress(Some(thumb::Progress::Part(p))))?;
            }
        }
        Ok(())
    })();
    if let Err(e) = r {
        progress(Some(thumb::Progress::Failed));
        return Err(e);
    }
    progress(None);
    if cfg.screenshot_notification {
        output::toast(&tr("Recording saved"), &notify_text(&cfg.notification_body_template, mode, &job.meta, &out), Some(&out));
    }
    crate::script::after(ui, &Some(out), mode, &job.meta);
    Ok(())
}
pub fn container_args(f: Format, enc: &str) -> Vec<&'static str> {
    let mut v = vec![];
    if matches!(f, Format::Mp4 | Format::Mov) {
        v.extend(["-movflags", "+faststart"]);
        if enc.starts_with("hevc") || enc == "libx265" {
            v.extend(["-tag:v", "hvc1"]);
        }
    }
    v
}
/// Run FFmpeg and report its position as a part of `length`.
pub fn track_progress(c: &mut Command, length: Duration, tell: &dyn Fn(f32)) -> Result<()> {
    let mut p = c.args(["-progress", "pipe:1"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    for l in BufReader::new(p.stdout.take().unwrap()).lines().map_while(|l| l.ok()) {
        if let Some(us) = l.strip_prefix("out_time_us=").and_then(|v| v.parse::<f32>().ok()) {
            tell((us / 1e6 / length.as_secs_f32().max(0.01)).clamp(0.0, 1.0));
        }
    }
    check(p, "output")
}
pub fn animate(exe: &Path, from: &Path, out: &Path, cfg: &Config, length: Duration, tell: &dyn Fn(f32)) -> Result<()> {
    let mut c = command(exe);
    c.arg("-i").arg(from);
    match cfg.record_format {
        Format::Gif => {
            let pal = Temp(from.with_extension("palette.png"));
            let mut p = command(exe);
            p.arg("-i").arg(from).args(["-vf", "palettegen=stats_mode=diff", "-update", "1"]).arg(&pal.0);
            check(p.stdin(Stdio::null()).stderr(Stdio::piped()).spawn()?, "palette")?;
            c.arg("-i").arg(&pal.0).args(["-lavfi", "paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle", "-loop", "0"]).arg(out);
            track_progress(&mut c, length, tell)
        }
        Format::Apng => track_progress(c.args(["-f", "apng", "-plays", "0"]).arg(out), length, tell),
        _ => track_progress(c.args(["-c:v", "libwebp_anim", "-loop", "0", "-q:v", "82"]).arg(out), length, tell),
    }
}

// ---- the frame and the sleek floating pill control on screen ----
struct Panel {
    area: RectF,
    count: Instant,
    seconds: u32,
    scale: f32,
}
struct Bar {
    ui: Ui,
    scale: f32,
    count: bool,
    has_cam: bool,
    born: Instant,
    drag: Option<((i32, i32), (i32, i32), bool)>,
    drag_zone: RectF,
}
thread_local!(static SHOWN: RefCell<Vec<Rc<Window>>> = const { RefCell::new(vec![]) });
impl Panel {
    /// A click-through frame around the area and a sleek floating recording pill (`[■ 0:04 | ⏸ (📷) 🗑]`).
    fn open(area: Rect, seconds: u32, frame: bool, cam_anchor: Option<Rect>, has_cam: bool) -> Option<()> {
        let mons = monitors();
        let m = mons.iter().find(|m| m.rect.has(area.x + area.w / 2, area.y + area.h / 2)).or(mons.first())?;
        let s = m.scale;
        let whole = mons.iter().any(|m| m.rect.intersect(&area) == m.rect);
        let pad = (3.0 * s) as i32;
        let r = area.inflate(pad);
        let mut list = vec![];
        if frame && !whole || seconds > 0 {
            let v = Panel { area: area.offset(-r.x, -r.y).into(), count: Instant::now(), seconds, scale: s };
            let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_NOACTIVATE;
            list.extend(Window::open(Options { title: "HyprCapture recording frame", rect: r, style: WS_POPUP, ex, hdr: None }, Rc::new(RefCell::new(v))));
        }
        // Extra 8px padding around the pill for soft elevation shadow.
        let pill_w = if has_cam { 226.0 } else { 192.0 };
        let (bw, bh) = (((pill_w + 16.0) * s).round() as i32, ((44.0 + 16.0) * s).round() as i32);
        let (x, y) = if let Some(cr) = cam_anchor {
            // Center directly beneath the floating camera bubble (matching Recordly/Loom reference).
            let cx = cr.x + cr.w / 2 - bw / 2;
            let cy = cr.b() + (6.0 * s) as i32;
            (
                cx.clamp(m.work.x + 8, (m.work.r() - bw - 8).max(m.work.x + 8)),
                cy.clamp(m.work.y + 8, (m.work.b() - bh - 8).max(m.work.y + 8)),
            )
        } else {
            let y = if area.b() + bh + (12.0 * s) as i32 <= m.work.b() { area.b() + (6.0 * s) as i32 } else { m.work.b() - bh - (14.0 * s) as i32 };
            let x = (area.x + area.w / 2 - bw / 2).clamp(m.work.x + 8, (m.work.r() - bw - 8).max(m.work.x + 8));
            (x, y)
        };
        let v = Bar { ui: Ui::default(), scale: s, count: seconds > 0, has_cam, born: Instant::now(), drag: None, drag_zone: RectF::default() };
        list.extend(Window::open(
            Options { title: "HyprCapture recording", rect: Rect::new(x, y, bw, bh), style: WS_POPUP, ex: WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED, hdr: None },
            Rc::new(RefCell::new(v)),
        ));
        for w in &list {
            w.exclude_from_capture();
            w.show(false);
            w.timer(1, 100);
        }
        SHOWN.with_borrow_mut(|s| s.extend(list));
        Some(())
    }
    fn close(_: ()) {
        Self::hide_all();
    }
    fn hide_all() {
        SHOWN.with_borrow_mut(|s| s.drain(..).for_each(|w| w.close()));
    }
}
impl View for Panel {
    fn paint(&mut self, c: &Canvas, _: &Rc<Window>) -> bool {
        let s = self.scale;
        let t = self.count.elapsed().as_secs_f32();
        let left = self.seconds as f32 - t;
        c.frame(self.area.inset(-s), 0.0, 2.0 * s, alpha(rgb(0xffffff), 0.9));
        if left > 0.0 {
            let k = ease((1.0 - left.fract()).min(0.25) / 0.25);
            let r = RectF::new(self.area.cx() - 48.0 * s, self.area.cy() - 48.0 * s, 96.0 * s, 96.0 * s);
            c.layer(k, None, || {
                c.rrect(r, 12.0 * s, alpha(rgb(0x141416), 0.9));
                c.text(&format!("{:.0}", left.ceil()), r, &Font { size: 48.0 * s, ..ui_bold(48.0) }, rgb(0xffffff), Align::Center);
            });
        }
        left > 0.0
    }
    fn event(&mut self, _: Ev, _: &Rc<Window>) {}
}
impl View for Bar {
    fn paint(&mut self, c: &Canvas, w: &Rc<Window>) -> bool {
        let t = Theme::system();
        let (ww, wh) = (w.size.get().0 as f32 / self.scale, w.size.get().1 as f32 / self.scale);
        let now = NOW.lock().unwrap().clone();
        let paused = PAUSED.load(Ordering::Relaxed);
        let cam_shown = CAM_SHOWN.load(Ordering::Relaxed);
        let has_cam = now.as_ref().map_or(self.has_cam, |n| n.has_cam);
        let secs = now.as_ref().map_or(0, |n| n.elapsed().as_secs());
        let mut do_stop = false;
        let mut do_pause = false;
        let mut do_cam = false;
        let mut do_discard = false;
        let k = ease(self.born.elapsed().as_secs_f32() / 0.14);
        let a = self.ui.frame(c, self.scale, |ui, c| {
            c.layer(k, None, || {
                let pill = RectF::new(8.0, 8.0, (ww - 16.0).max(40.0), (wh - 16.0).max(32.0));
                let rad = pill.h * 0.5;
                ui.cover(pill);
                self.drag_zone = pill;

                // Soft layered shadow + crisp rounded-full pill surface
                c.rrect(pill.offset(0.0, 3.0).inset(-1.0), rad + 1.0, alpha(rgb(0x000000), if t.dark { 0.38 } else { 0.16 }));
                c.rrect(pill.offset(0.0, 1.0), rad, alpha(rgb(0x000000), if t.dark { 0.24 } else { 0.08 }));
                let pill_bg = if t.dark { rgb(0x1b1b1f) } else { rgb(0xffffff) };
                let pill_bd = if t.dark { rgb(0x32323a) } else { rgb(0xe4e4e7) };
                c.rrect(pill, rad, pill_bg);
                c.frame(pill.inset(0.5), rad - 0.5, 1.0, pill_bd);

                // Left group: Red rounded-square Stop button + Timer (click to Stop & Save)
                let red = rgb(0xef4444);
                let stop_w = 88.0;
                let stop_r = RectF::new(pill.x + 6.0, pill.y + 4.0, stop_w, pill.h - 8.0);
                let (s_hot, _, s_click) = ui.behave(id("rec_stop"), stop_r, true);
                let sh = ui.anim(id("rec_stop"), s_hot as u32 as f32, 90.0);
                if sh > 0.01 {
                    c.rrect(stop_r, (pill.h - 8.0) * 0.5, alpha(red, 0.12 * sh));
                }
                let sq = RectF::new(stop_r.x + 11.0, stop_r.cy() - 6.0, 12.0, 12.0);
                c.rrect(sq, 3.2, if paused { t.muted } else { red });

                let text = if now.is_none() && self.count {
                    tr("Ready")
                } else {
                    format!("{}:{:02}", secs / 60, secs % 60)
                };
                let time_col = if paused { t.muted } else if now.is_some() { red } else { t.ink };
                c.text(&text, RectF::new(sq.r() + 9.0, pill.y, stop_r.r() - sq.r() - 12.0, pill.h), &ui_medium(14.0), time_col, Align::Left);
                if s_click && self.drag.is_none_or(|d| !d.2) {
                    do_stop = true;
                }

                // Crisp vertical divider
                let div_x = stop_r.r() + 4.0;
                c.fill(RectF::new(div_x, pill.cy() - 9.0, 1.0, 18.0), pill_bd);

                // Right action icons: Pause/Resume, optional Camera show/hide, Discard
                let mut ix = div_x + 8.0;
                let btn_sz = 32.0;
                let iy = pill.cy() - btn_sz * 0.5;

                // Pause / Resume
                let pr = RectF::new(ix, iy, btn_sz, btn_sz);
                let (p_hot, _, p_click) = ui.behave(id("rec_pause"), pr, now.is_some());
                let ph = ui.anim(id("rec_pause"), p_hot as u32 as f32, 90.0);
                if ph > 0.01 {
                    c.circle(pr.center(), 14.0, alpha(t.hover, ph));
                }
                c.icon(if paused { "play" } else { "pause" }, pr, 18.0, 0.0, alpha(t.ink, if now.is_some() { 1.0 } else { 0.35 }));
                if p_click {
                    do_pause = true;
                }
                ix += btn_sz + 2.0;

                // Camera bubble visibility toggle (when camera is active)
                if has_cam {
                    let cr = RectF::new(ix, iy, btn_sz, btn_sz);
                    let (c_hot, _, c_click) = ui.behave(id("rec_cam"), cr, true);
                    let ch = ui.anim(id("rec_cam"), c_hot as u32 as f32, 90.0);
                    if ch > 0.01 {
                        c.circle(cr.center(), 14.0, alpha(t.hover, ch));
                    }
                    c.icon("videocam", cr, 17.5, 0.0, alpha(t.ink, if cam_shown { 1.0 } else { 0.38 }));
                    if c_click {
                        do_cam = true;
                    }
                    ix += btn_sz + 2.0;
                }

                // Discard recording (trash icon)
                let dr = RectF::new(ix, iy, btn_sz, btn_sz);
                let (d_hot, _, d_click) = ui.behave(id("rec_discard"), dr, true);
                let dh = ui.anim(id("rec_discard"), d_hot as u32 as f32, 90.0);
                if dh > 0.01 {
                    c.circle(dr.center(), 14.0, alpha(red, 0.14 * dh));
                }
                c.icon("delete", dr, 17.5, 0.0, crate::gfx::mix(red, t.muted, dh));
                if d_click {
                    do_discard = true;
                }
            });
        });
        if do_stop {
            stop();
        } else if do_pause {
            toggle_pause();
            w.redraw();
        } else if do_cam {
            toggle_cam_bubble();
            w.redraw();
        } else if do_discard {
            discard();
        }
        a || k < 1.0
    }
    fn event(&mut self, ev: Ev, w: &Rc<Window>) {
        match ev {
            Ev::Down(Btn::Left) => {
                let mut rect = windows::Win32::Foundation::RECT::default();
                unsafe {
                    let _ = GetWindowRect(w.hwnd, &mut rect);
                    SetCapture(w.hwnd);
                }
                self.drag = Some((cursor_pos(), (rect.left, rect.top), false));
                self.ui.event(&ev, self.scale);
            }
            Ev::Move(_) => {
                if let Some((start_c, start_w, moved)) = &mut self.drag {
                    let now = cursor_pos();
                    let dx = now.0 - start_c.0;
                    let dy = now.1 - start_c.1;
                    if *moved || dx.abs() + dy.abs() > 5 {
                        *moved = true;
                        let sz = w.size.get();
                        unsafe {
                            let _ = SetWindowPos(w.hwnd, Some(HWND_TOPMOST), start_w.0 + dx, start_w.1 + dy, sz.0, sz.1, SWP_NOACTIVATE | SWP_NOSIZE);
                        }
                        return;
                    }
                }
                self.ui.event(&ev, self.scale);
            }
            Ev::Up(Btn::Left) => {
                let was_drag = self.drag.take().is_some_and(|d| d.2);
                unsafe {
                    let _ = ReleaseCapture();
                }
                if !was_drag {
                    self.ui.event(&ev, self.scale);
                } else {
                    self.ui.event(&Ev::Leave, self.scale);
                }
            }
            _ => {
                self.ui.event(&ev, self.scale);
            }
        }
        w.redraw();
    }
}
