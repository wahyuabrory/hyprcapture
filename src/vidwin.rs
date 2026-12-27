//! Advanced Loom + Screen Studio style video editor: multi-cut timeline, waveform,
//! auto-remove silence, smooth zoom keyframes, auto-zoom on clicks, crop/rotate/flip,
//! timed blur/redact/text/arrows/highlights, auto-captions + SRT, synced face/phone camera,
//! Backdrop + rounded corners, voice enhance + background music, and Drive/YouTube/Custom upload.
use crate::ann::{Cache, Picture};
use crate::camera::{CamMeta, ClickEvent, CursorSample, sidecar_clicks, sidecar_cursor, sidecar_meta, sidecar_video};
use crate::capture::{cursor_pos, monitors};
use crate::config::*;
use crate::doc::{Backdrop, GRADIENTS};
use crate::editor::{TOP, readout, window_theme};
use crate::gfx::*;
use crate::i18n::tr;
use crate::img::{Image, Rect};
use crate::output;
use crate::record;
use crate::ui::*;
use crate::upload::UploadOutcome;
use crate::vid_model::*;
use crate::win::*;
use anyhow::{Context, Result, bail};
use std::cell::RefCell;
use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HWND;
use windows::Win32::Media::Audio::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::HSTRING;

const FOOT: f32 = 148.0;
const SPEEDS: [f64; 6] = [0.5, 1.0, 1.5, 2.0, 3.0, 4.0];
const PICTURES: usize = 18;
const SHORTEST: f64 = 0.1;
const FORMATS: [(&str, Format); 7] =
    [("mp4", Format::Mp4), ("webm", Format::Webm), ("gif", Format::Gif), ("mov", Format::Mov), ("mkv", Format::Mkv), ("apng", Format::Apng), ("webp", Format::Webp)];

#[derive(Clone, Debug)]
struct Info {
    w: i32,
    h: i32,
    length: f64,
    fps: f64,
    sound: bool,
    alpha: bool,
}
#[derive(Clone)]
struct Clip {
    exe: PathBuf,
    path: PathBuf,
    info: Info,
}
fn hwnd(h: isize) -> HWND {
    HWND(h as *mut _)
}
fn clock(t: f64) -> String {
    let t = (t.max(0.0) * 10.0).round() / 10.0;
    format!("{}:{:04.1}", (t / 60.0) as u32, t % 60.0)
}
pub fn is_video(p: &Path) -> bool {
    let e = p.extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase());
    e != "webp" && FORMATS.iter().any(|f| f.0 == e)
}
fn still(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif") || e.eq_ignore_ascii_case("apng"))
}

fn probe(exe: &Path, path: &Path) -> Result<Info> {
    let o = Command::new(exe).creation_flags(crate::ocr::NO_WINDOW).args(["-hide_banner", "-i"]).arg(path).stdin(Stdio::null()).output()?;
    let s = String::from_utf8_lossy(&o.stderr);
    let time = s.split("Duration: ").nth(1).and_then(|t| t.split(',').next()).unwrap_or("");
    let length = time.split(':').try_fold(0.0, |a, p| p.trim().parse::<f64>().map(|v| a * 60.0 + v)).unwrap_or(0.0);
    let v = s.lines().find(|l| l.contains("Video:")).context("The file has no picture")?;
    let size = v.split([' ', ',']).find_map(|p| {
        let (w, h) = p.split_once('x')?;
        Some((w.parse::<i32>().ok()?, h.parse::<i32>().ok()?)).filter(|s| s.0 > 1 && s.1 > 1)
    });
    let (w, h) = size.context("The file has no picture size")?;
    let fps = v.split(',').find_map(|p| p.trim().strip_suffix(" fps")?.parse::<f64>().ok()).unwrap_or(30.0).clamp(1.0, 240.0);
    if length <= 0.0 {
        bail!("{}", tr("FFmpeg cannot read the length of this file"));
    }
    let alpha = !v.contains("Video: gif") && (v.contains("yuva") || v.contains("bgra") || v.contains("rgba") || s.lines().any(|l| l.trim().to_lowercase().starts_with("alpha_mode") && l.trim().ends_with('1')));
    Ok(Info { w, h, length, fps, sound: s.lines().any(|l| l.contains("Audio:")), alpha })
}

impl Clip {
    fn input(&self, at: f64, len: f64) -> Command {
        let mut c = record::command(&self.exe);
        if self.info.alpha && self.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("webm")) {
            c.args(["-c:v", "libvpx-vp9"]);
        }
        c.args(["-ss", &format!("{at:.4}"), "-t", &format!("{len:.4}"), "-i"]).arg(&self.path);
        c
    }
    fn picture_filter(&self, w: i32, h: i32) -> String {
        format!("scale={w}:{h}{}", if self.info.alpha { ",format=bgra,premultiply=inplace=1" } else { "" })
    }
    fn picture(&self, at: f64, w: i32, h: i32) -> Result<Image> {
        let at = at.min(self.info.length - 1.5 / self.info.fps).max(0.0);
        let o = self
            .input(at, self.info.length)
            .args(["-frames:v", "1", "-vf", &self.picture_filter(w, h), "-pix_fmt", "bgra", "-f", "rawvideo", "-"])
            .stdin(Stdio::null())
            .output()?;
        if o.stdout.len() != w as usize * h as usize * 4 {
            bail!("{}", String::from_utf8_lossy(&o.stderr).lines().next().unwrap_or("FFmpeg sent no picture"));
        }
        Ok(Image::new(w, h, o.stdout))
    }
}

fn cam_picture(exe: &Path, path: &Path, at: f64) -> Option<Image> {
    let (w, h) = (320i32, 240i32);
    let o = record::command(exe)
        .args(["-ss", &format!("{:.4}", at.max(0.0)), "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf", &format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}"), "-pix_fmt", "bgra", "-f", "rawvideo", "-"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    (o.stdout.len() == w as usize * h as usize * 4).then(|| Image::new(w, h, o.stdout))
}

// ---- Segment-aware synced playback (skips cuts, follows per-segment speed & camera) ----
struct Player {
    child: Child,
    cam_child: Option<Child>,
    frames: mpsc::Receiver<Vec<u8>>,
    cam_frames: Option<mpsc::Receiver<Vec<u8>>>,
    next: Option<Vec<u8>>,
    cam_last: Option<Image>,
    count: u32,
    rate: f64,
    size: (i32, i32),
    began: Option<Instant>,
    from: f64,
    seg_end: f64,
    speed: f64,
    go: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}
impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(mut c) = self.cam_child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
impl Player {
    fn start(clip: &Clip, edit: &Edit, at: f64, seg_end: f64, speed: f64, size: (i32, i32), mute: Arc<AtomicBool>) -> Result<Player> {
        let rate = (clip.info.fps * speed).min(60.0);
        let (w, h) = size;
        let len = (seg_end - at).max(0.05);
        let vf = format!("setpts=(PTS-STARTPTS)/{speed:.4},fps={rate:.3},{}", clip.picture_filter(w, h));
        let mut child = clip.input(at, len).args(["-an", "-vf", &vf, "-pix_fmt", "bgra", "-f", "rawvideo", "-"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let mut from = child.stdout.take().context("no output")?;
        let (tx, frames) = mpsc::sync_channel(4);
        std::thread::spawn(move || loop {
            let mut b = vec![0; w as usize * h as usize * 4];
            if from.read_exact(&mut b).is_err() || tx.send(b).is_err() {
                break;
            }
        });

        // Optional lightweight synced camera preview stream (320x240)
        let (cam_child, cam_frames) = if let Some(cp) = edit.has_cam().then(|| edit.cam.path.clone()).flatten() {
            let (cw, ch) = (320i32, 240i32);
            let cvf = format!("setpts=(PTS-STARTPTS)/{speed:.4},fps={rate:.3},scale={cw}:{ch}:force_original_aspect_ratio=increase,crop={cw}:{ch}");
            if let Ok(mut cc) = record::command(&clip.exe)
                .args(["-ss", &format!("{at:.4}"), "-t", &format!("{len:.4}"), "-i"])
                .arg(&cp)
                .args(["-an", "-vf", &cvf, "-pix_fmt", "bgra", "-f", "rawvideo", "-"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
            {
                let mut cfrom = cc.stdout.take().unwrap();
                let (ctx, crx) = mpsc::sync_channel(3);
                std::thread::spawn(move || loop {
                    let mut b = vec![0; cw as usize * ch as usize * 4];
                    if cfrom.read_exact(&mut b).is_err() || ctx.send(b).is_err() {
                        break;
                    }
                });
                (Some(cc), Some(crx))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

        let (go, stop) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        if clip.info.sound {
            let mut c = clip.input(at, len);
            c.args(["-vn", "-af", &format!("{},volume={:.3}", atempo_chain(speed), edit.volume), "-f", "s16le", "-ar", "48000", "-ac", "2", "-"]);
            let (go, stop) = (go.clone(), stop.clone());
            std::thread::spawn(move || {
                if let Err(e) = sound(c, &go, &stop, &mute) {
                    crate::log(&format!("video sound: {e:#}"));
                }
            });
        }
        Ok(Player { child, cam_child, frames, cam_frames, next: None, cam_last: None, count: 0, rate, size, began: None, from: at, seg_end, speed, go, stop })
    }
    fn step(&mut self) -> (Option<Image>, Option<Image>, bool) {
        let mut show = None;
        let mut cam_show = None;
        loop {
            if self.next.is_none() {
                match self.frames.try_recv() {
                    Ok(f) => self.next = Some(f),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(_) => return (show, cam_show.or_else(|| self.cam_last.clone()), self.time() >= self.from + self.count as f64 / self.rate * self.speed),
                }
            }
            let began = *self.began.get_or_insert_with(Instant::now);
            self.go.store(true, Ordering::Relaxed);
            if (self.count as f64) / self.rate > began.elapsed().as_secs_f64() {
                break;
            }
            self.count += 1;
            show = self.next.take().map(|f| Image::new(self.size.0, self.size.1, f));
            if let Some(crx) = &self.cam_frames
                && let Ok(cf) = crx.try_recv()
            {
                let img = Image::new(320, 240, cf);
                self.cam_last = Some(img.clone());
                cam_show = Some(img);
            }
        }
        (show, cam_show, false)
    }
    fn time(&self) -> f64 {
        (self.from + self.began.map_or(0.0, |b| b.elapsed().as_secs_f64()) * self.speed).min(self.seg_end)
    }
}

fn sound(mut c: Command, go: &AtomicBool, stop: &AtomicBool, mute: &AtomicBool) -> Result<()> {
    const PART: usize = 48000 / 50 * 4;
    let size = size_of::<WAVEHDR>() as u32;
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let mut from = child.stdout.take().context("no output")?;
    let f = WAVEFORMATEX { wFormatTag: WAVE_FORMAT_PCM as u16, nChannels: 2, nSamplesPerSec: 48000, nAvgBytesPerSec: 192000, nBlockAlign: 4, wBitsPerSample: 16, cbSize: 0 };
    let mut out = HWAVEOUT::default();
    unsafe {
        let r = waveOutOpen(Some(&mut out), WAVE_MAPPER, &f, None, None, CALLBACK_NULL);
        if r != 0 {
            let _ = child.kill();
            bail!("waveOutOpen {r}");
        }
        waveOutPause(out);
        let mut data = vec![vec![0u8; PART]; 5];
        let mut heads: Vec<WAVEHDR> = data.iter_mut().map(|d| WAVEHDR { lpData: windows::core::PSTR(d.as_mut_ptr()), dwBufferLength: PART as u32, ..Default::default() }).collect();
        for h in &mut heads {
            waveOutPrepareHeader(out, h, size);
        }
        let mut i = 0;
        let mut playing = false;
        let mut left = heads.len();
        while !stop.load(Ordering::Relaxed) {
            if !playing && go.load(Ordering::Relaxed) {
                waveOutRestart(out);
                playing = true;
            }
            let flags = std::ptr::read_volatile(&raw const heads[i].dwFlags);
            if flags & WHDR_INQUEUE != 0 {
                std::thread::sleep(Duration::from_millis(4));
                continue;
            }
            if left < heads.len() {
                if left == 0 {
                    break;
                }
                left -= 1;
                i = (i + 1) % heads.len();
                continue;
            }
            if from.read_exact(&mut data[i]).is_err() {
                left = heads.len() - 1;
                i = (i + 1) % heads.len();
                continue;
            }
            if mute.load(Ordering::Relaxed) {
                data[i].fill(0);
            }
            waveOutWrite(out, &mut heads[i], size);
            i = (i + 1) % heads.len();
        }
        waveOutReset(out);
        for h in &mut heads {
            waveOutUnprepareHeader(out, h, size);
        }
        waveOutClose(out);
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(())
}

// ---- Editor interaction state ----
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Select,
    Crop,
    Blur,
    Redact,
    Highlight,
    Arrow,
    Text,
    Zoom,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Panel {
    None,
    Share,
    Crop,
    Blur,
    Zoom,
    Annotate,
    Camera,
    Backdrop,
    LookAudio,
    Output,
}
#[derive(Clone, Copy, PartialEq)]
enum Grab {
    From,
    To,
    Head,
    CamBubble,
    DrawOverlay(P),
    CropDrag(P),
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum ShareTarget {
    Drive,
    YouTube,
    S3,
    Custom,
}

struct VidWin {
    clip: Clip,
    edit: Edit,
    initial: Edit,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    clicks: Vec<ClickEvent>,
    cursor_trail: Vec<CursorSample>,
    last_share_url: Option<String>,
    waveform: Vec<f32>,
    ui: Ui,
    cache: Cache,
    theme: Theme,
    me: isize,
    mouse: P,
    pos: f64,
    frame: Option<Image>,
    cam_frame: Option<Image>,
    play: Option<Player>,
    mute: Arc<AtomicBool>,
    strip: Vec<Image>,
    size: (i32, i32),
    want: Option<f64>,
    seeking: bool,
    drag: Option<Grab>,
    tool: Tool,
    panel: Panel,
    panel_anchor: f32,
    overlay_whole: bool,
    overlay_color: u32,
    draft_text: String,
    draft_caption: String,
    sel_zoom: Option<usize>,
    sel_overlay: Option<usize>,
    /// Timeline zoom (1.0 = full clip) and scroll offset (seconds).
    tl_zoom: f64,
    tl_scroll: f64,
    /// Video preview rect & timeline strip rect in window pixels.
    vid_box: RectF,
    track: RectF,
    fx_track: RectF,
    controls: Vec<RectF>,
    busy: Option<(String, Arc<AtomicU32>)>,
    status: Option<(String, Instant)>,
    made: Option<(Edit, PathBuf)>,
    closed: Arc<AtomicBool>,
}

type Open = (isize, Weak<RefCell<VidWin>>, Weak<Window>);
thread_local!(static OPEN: RefCell<Vec<Open>> = const { RefCell::new(vec![]) });
fn with_view(h: isize, f: impl FnOnce(&mut VidWin)) {
    let v = OPEN.with_borrow(|o| o.iter().find(|e| e.0 == h).and_then(|e| Some((e.1.upgrade()?, e.2.upgrade()?))));
    if let Some((v, w)) = v {
        f(&mut v.borrow_mut());
        w.redraw();
    }
}

pub fn open(path: PathBuf) {
    let cfg = Config::load().unwrap_or_default();
    let Some(exe) = record::ffmpeg(&cfg) else {
        return output::toast(&tr("Cannot open the video"), &tr("FFmpeg is not installed. Run: winget install Gyan.FFmpeg"), None);
    };
    let ui = Remote::new();
    std::thread::spawn(move || {
        let r = probe(&exe, &path);
        ui.run(move || match r {
            Ok(info) if info.length < 0.15 && still(&path) => crate::editwin::open_picture(path),
            Ok(info) => show(Clip { exe, path, info }),
            Err(_) if still(&path) => crate::editwin::open_picture(path),
            Err(e) => output::toast(&tr("Cannot open the video"), &format!("{e:#}"), None),
        });
    });
}

fn show(clip: Clip) {
    let mons = monitors();
    let c = cursor_pos();
    let Some(m) = mons.iter().find(|m| m.rect.has(c.0, c.1)).or(mons.first()) else { return };
    let (s, i) = (m.scale, clip.info.clone());
    let (iw, ih, bars) = (i.w as f32, i.h as f32, (TOP + FOOT) * s);
    let (mw, mh) = (m.work.w as f32 * 0.86, m.work.h as f32 * 0.88);
    let k = (mw / iw).min((mh - bars) / ih).min(1.0);
    let (w, h) = ((iw * k).max(1000.0 * s).min(mw).round() as i32, ((ih * k).max(460.0 * s) + bars).min(mh).round() as i32);
    let r = Rect::new(m.work.x + (m.work.w - w) / 2, m.work.y + (m.work.h - h) / 2, w, h);
    let title = format!("{} · HyprCapture", clip.path.file_name().unwrap_or_default().to_string_lossy());
    let v = Rc::new(RefCell::new(VidWin::new(clip.clone())));
    match Window::open(Options { title: &title, rect: r, style: WS_OVERLAPPEDWINDOW, ex: WINDOW_EX_STYLE(0), hdr: m.hdr }, v.clone()) {
        Ok(w) => {
            let h = w.hwnd.0 as isize;
            w.frameless((780.0, 500.0));
            OPEN.with_borrow_mut(|o| {
                o.retain(|e| e.1.strong_count() > 0);
                o.push((h, Rc::downgrade(&v), Rc::downgrade(&w)));
            });
            let closed = {
                let mut v = v.borrow_mut();
                v.me = h;
                v.seek(0.0);
                v.closed.clone()
            };
            w.show(true);

            // Background single-pass filmstrip + waveform extraction (low priority, low RAM).
            let ui = Remote::new();
            let c1 = clip.clone();
            let cl1 = closed.clone();
            std::thread::spawn(move || {
                let th = 72;
                let tw = ((c1.info.w as f32 / c1.info.h as f32 * th as f32) as i32).clamp(16, 200);
                let strip = extract_filmstrip(&c1.exe, &c1.path, c1.info.length, PICTURES, tw, th);
                if !cl1.load(Ordering::Relaxed) && !strip.is_empty() {
                    ui.run(move || with_view(h, |v| v.strip = strip));
                }
            });
            if clip.info.sound {
                let c2 = clip.clone();
                let cl2 = closed;
                std::thread::spawn(move || {
                    let wf = extract_waveform(&c2.exe, &c2.path, 240);
                    if !cl2.load(Ordering::Relaxed) && !wf.is_empty() {
                        ui.run(move || with_view(h, |v| v.waveform = wf));
                    }
                });
            }
        }
        Err(e) => crate::log(&format!("video editor: {e:#}")),
    }
}

impl VidWin {
    fn new(clip: Clip) -> Self {
        let i = &clip.info;
        // Keep native resolution up to 1440p so 2x-3x zoom previews stay razor sharp.
        let k = (2560.0 / i.w as f32).min(1440.0 / i.h as f32).min(1.0);
        let size = (((i.w as f32 * k) as i32).max(2) & !1, ((i.h as f32 * k) as i32).max(2) & !1);
        let ext = clip.path.extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase());
        let source = FORMATS.iter().find(|f| f.0 == ext).map_or(Format::Mp4, |f| f.1);

        // Auto-load synced camera sidecar and click tracking sidecar if recorded alongside this video.
        let cam_p = sidecar_video(&clip.path);
        let cam_path = cam_p.is_file().then_some(cam_p);
        let cam_meta: Option<CamMeta> = std::fs::read_to_string(sidecar_meta(&clip.path)).ok().and_then(|s| serde_json::from_str(&s).ok());
        let clicks: Vec<ClickEvent> = std::fs::read_to_string(sidecar_clicks(&clip.path)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let cursor_trail: Vec<CursorSample> = std::fs::read_to_string(sidecar_cursor(&clip.path)).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();

        let mut edit = Edit::initial(i.length, source, cam_path, cam_meta);
        if !cursor_trail.is_empty() {
            edit.cursor_smooth = true;
        }
        Self {
            initial: edit.clone(),
            edit,
            undo: vec![],
            redo: vec![],
            clicks,
            cursor_trail,
            last_share_url: None,
            waveform: vec![],
            size,
            clip,
            ui: Ui::default(),
            cache: Cache::default(),
            theme: window_theme(),
            me: 0,
            mouse: (0.0, 0.0),
            pos: 0.0,
            frame: None,
            cam_frame: None,
            play: None,
            mute: Default::default(),
            strip: vec![],
            want: None,
            seeking: false,
            drag: None,
            tool: Tool::Select,
            panel: Panel::None,
            panel_anchor: 200.0,
            overlay_whole: false,
            overlay_color: 0xf4f4f5,
            draft_text: "Note".into(),
            draft_caption: String::new(),
            sel_zoom: None,
            sel_overlay: None,
            tl_zoom: 1.0,
            tl_scroll: 0.0,
            vid_box: RectF::default(),
            track: RectF::default(),
            fx_track: RectF::default(),
            controls: vec![],
            busy: None,
            status: None,
            made: None,
            closed: Default::default(),
        }
    }

    fn say(&mut self, s: impl Into<String>) {
        self.status = Some((s.into(), Instant::now()));
    }
    fn snapshot(&mut self) {
        if self.undo.last() != Some(&self.edit) {
            self.undo.push(self.edit.clone());
            if self.undo.len() > 60 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
    }
    fn do_undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            self.play = None;
            self.redo.push(std::mem::replace(&mut self.edit, prev));
            self.say(tr("Undone"));
        }
    }
    fn do_redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.play = None;
            self.undo.push(std::mem::replace(&mut self.edit, next));
            self.say(tr("Redone"));
        }
    }
    fn changed(&self) -> bool {
        self.edit != self.initial
    }
    fn open_panel(&mut self, p: Panel, anchor_x: f32) {
        self.panel = if self.panel == p { Panel::None } else { p };
        self.panel_anchor = anchor_x;
    }

    fn seek(&mut self, t: f64) {
        self.pos = t.clamp(0.0, self.clip.info.length);
        self.want = Some(self.pos);
        self.load();
    }
    fn load(&mut self) {
        if self.seeking {
            return;
        }
        let Some(t) = self.want.take() else { return };
        self.seeking = true;
        let (clip, (w, h), me, ui) = (self.clip.clone(), self.size, self.me, Remote::new());
        let cam_p = self.edit.has_cam().then(|| self.edit.cam.path.clone()).flatten();
        std::thread::spawn(move || {
            let r = clip.picture(t, w, h);
            let cf = cam_p.as_deref().and_then(|p| cam_picture(&clip.exe, p, t));
            ui.run(move || {
                with_view(me, |v| {
                    v.seeking = false;
                    match r {
                        Ok(i) if v.play.is_none() => {
                            v.frame = Some(i);
                            if cf.is_some() {
                                v.cam_frame = cf;
                            }
                        }
                        Ok(_) => {}
                        Err(e) => v.say(format!("{e:#}")),
                    }
                    v.load();
                })
            });
        });
    }

    fn start_play_at(&mut self, at: f64) {
        let Some(next) = self.edit.next_active_time(at) else {
            self.play = None;
            return;
        };
        let Some(seg) = self.edit.active_segments().into_iter().find(|s| next >= s.from - 0.01 && next < s.to - 0.01) else {
            self.play = None;
            return;
        };
        self.pos = next;
        self.want = None;
        self.mute.store(self.edit.mute, Ordering::Relaxed);
        match Player::start(&self.clip, &self.edit, next, seg.to, seg.speed, self.size, self.mute.clone()) {
            Ok(p) => self.play = Some(p),
            Err(e) => self.say(format!("{e:#}")),
        }
    }
    fn toggle_play(&mut self) {
        if self.play.take().is_some() {
            return;
        }
        let at = if self.pos < self.edit.from || self.pos >= self.edit.to - 1.5 / self.clip.info.fps { self.edit.from } else { self.pos };
        self.start_play_at(at);
    }
    fn jump(&mut self, t: f64) {
        self.play = None;
        self.seek(t);
    }
    fn set_from(&mut self, t: f64) {
        self.edit.from = t.clamp(0.0, (self.edit.to - SHORTEST).max(0.0));
        self.jump(self.edit.from);
    }
    fn set_to(&mut self, t: f64) {
        self.edit.to = t.clamp((self.edit.from + SHORTEST).min(self.clip.info.length), self.clip.info.length);
        self.jump(self.edit.to);
    }

    /// Export (if changed) then copy, save, or upload.
    fn export(&mut self, copy: bool, share: Option<ShareTarget>) {
        if self.busy.is_some() {
            return;
        }
        if !self.changed() || self.made.as_ref().is_some_and(|m| m.0 == self.edit && m.1.is_file()) {
            let p = if self.changed() { self.made.as_ref().unwrap().1.clone() } else { self.clip.path.clone() };
            return self.after_export(copy, share, p);
        }
        self.play = None;
        let ext = FORMATS.iter().find(|f| f.1 == self.edit.format).map_or("mp4", |f| f.0);
        let stem = self.clip.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let dir = self.clip.path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let out = (1..).map(|n| dir.join(if n == 1 { format!("{stem}-edit.{ext}") } else { format!("{stem}-edit-{n}.{ext}") })).find(|p| !p.exists()).unwrap();
        let part = Arc::new(AtomicU32::new(0));
        self.busy = Some((tr("Exporting"), part.clone()));
        let (clip, edit, clicks, cursor_trail, me, ui) = (self.clip.clone(), self.edit.clone(), self.clicks.clone(), self.cursor_trail.clone(), self.me, Remote::new());
        std::thread::spawn(move || {
            let r = export_video(
                &clip.exe,
                &clip.path,
                clip.info.w,
                clip.info.h,
                clip.info.fps,
                clip.info.sound,
                clip.info.alpha,
                &edit,
                &clicks,
                &cursor_trail,
                &out,
                &|p| part.store((p * 1000.0) as u32, Ordering::Relaxed),
            );
            if r.is_err() {
                let _ = std::fs::remove_file(&out);
            }
            ui.run(move || {
                with_view(me, |v| {
                    v.busy = None;
                    match r {
                        Ok(()) => {
                            v.made = Some((edit, out.clone()));
                            v.after_export(copy, share, out);
                        }
                        Err(e) => {
                            crate::log(&format!("video export: {e:#}"));
                            v.say(format!("{e:#}"));
                        }
                    }
                })
            });
        });
    }

    fn after_export(&mut self, copy: bool, share: Option<ShareTarget>, p: PathBuf) {
        if let Some(target) = share {
            let cfg = Config::load().unwrap_or_default();
            let title = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let label = match target {
                ShareTarget::Drive => tr("Uploading to Google Drive"),
                ShareTarget::YouTube => tr("Uploading to YouTube"),
                ShareTarget::S3 => tr("Uploading to S3 / R2"),
                ShareTarget::Custom => tr("Uploading"),
            };
            self.busy = Some((label, Arc::new(AtomicU32::new(0))));
            let (me, ui) = (self.me, Remote::new());
            std::thread::spawn(move || {
                let r = match target {
                    ShareTarget::Drive => crate::upload::upload_google_drive(&p, &cfg),
                    ShareTarget::YouTube => crate::upload::upload_youtube(&p, &title, &cfg),
                    ShareTarget::S3 => crate::upload::upload_s3(&p, &cfg),
                    ShareTarget::Custom => crate::upload::upload_custom(&p, &cfg),
                };
                ui.run(move || {
                    with_view(me, |v| {
                        v.busy = None;
                        match r {
                            Ok(UploadOutcome::Url(u)) => {
                                v.last_share_url = Some(u.clone());
                                v.say(format!("{} {u}", tr("Link copied:")));
                                output::toast(&tr("Uploaded"), &u, None);
                            }
                            Ok(UploadOutcome::OpenedWeb(msg)) | Ok(UploadOutcome::Done(msg)) => v.say(msg),
                            Err(e) => {
                                crate::log(&format!("upload: {e:#}"));
                                v.say(format!("{e:#}"));
                            }
                        }
                    })
                });
            });
            return;
        }
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !copy {
            return self.say(format!("{} {name}", tr("Saved")));
        }
        match crate::clip::set_file(&p) {
            Ok(()) => self.say(format!("{} {name}", tr("Copied"))),
            Err(e) => self.say(format!("{e:#}")),
        }
    }

    fn run_auto_caption(&mut self) {
        if self.busy.is_some() {
            return;
        }
        if !self.clip.info.sound {
            return self.say(tr("This recording has no audio track"));
        }
        self.busy = Some((tr("Generating captions"), Arc::new(AtomicU32::new(0))));
        let (exe, path, me, ui) = (self.clip.exe.clone(), self.clip.path.clone(), self.me, Remote::new());
        let cfg = Config::load().unwrap_or_default();
        std::thread::spawn(move || {
            let r = auto_caption(&exe, &path, &cfg);
            ui.run(move || {
                with_view(me, |v| {
                    v.busy = None;
                    match r {
                        Ok(caps) => {
                            let n = caps.len();
                            v.snapshot();
                            v.edit.captions = caps;
                            v.edit.burn_captions = true;
                            v.say(format!("{n} {}", tr("captions generated")));
                        }
                        Err(e) => v.say(format!("{e:#}")),
                    }
                })
            });
        });
    }

    fn take_frame(&mut self) {
        self.play = None;
        let (clip, t, me, ui) = (self.clip.clone(), self.pos, self.me, Remote::new());
        std::thread::spawn(move || {
            let r = clip.picture(t, clip.info.w, clip.info.h);
            ui.run(move || match r {
                Ok(i) => crate::editwin::open(i, None),
                Err(e) => with_view(me, |v| v.say(format!("{e:#}"))),
            });
        });
    }

    // ---- timeline coordinate mapping (supports timeline zoom & pan) ----
    fn view_span(&self) -> (f64, f64) {
        let len = self.clip.info.length.max(0.1);
        let vis = (len / self.tl_zoom.clamp(1.0, 20.0)).max(0.5).min(len);
        let start = self.tl_scroll.clamp(0.0, (len - vis).max(0.0));
        (start, start + vis)
    }
    fn time_to_x(&self, t: f64, r: RectF) -> f32 {
        let (a, b) = self.view_span();
        r.x + ((t - a) / (b - a).max(0.001)) as f32 * r.w
    }
    fn x_to_time(&self, x: f32) -> f64 {
        let (a, b) = self.view_span();
        let frac = ((x - self.track.x) / self.track.w.max(1.0)).clamp(0.0, 1.0) as f64;
        (a + frac * (b - a)).clamp(0.0, self.clip.info.length)
    }
    fn zoom_timeline(&mut self, factor: f64, anchor_x: f32) {
        let pivot = self.x_to_time(anchor_x);
        let old_zoom = self.tl_zoom;
        self.tl_zoom = (self.tl_zoom * factor).clamp(1.0, 20.0);
        if (self.tl_zoom - old_zoom).abs() > 1e-4 {
            let len = self.clip.info.length.max(0.1);
            let vis = (len / self.tl_zoom).max(0.5).min(len);
            let frac = ((anchor_x - self.track.x) / self.track.w.max(1.0)).clamp(0.0, 1.0) as f64;
            self.tl_scroll = (pivot - frac * vis).clamp(0.0, (len - vis).max(0.0));
        }
    }

    fn norm_on_video(&self, p: P) -> (f32, f32) {
        let r = self.vid_box;
        (((p.0 - r.x) / r.w.max(1.0)).clamp(0.0, 1.0), ((p.1 - r.y) / r.h.max(1.0)).clamp(0.0, 1.0))
    }

    fn drag_to(&mut self, p: P) {
        match self.drag {
            Some(Grab::From) => self.set_from(self.x_to_time(p.0)),
            Some(Grab::To) => self.set_to(self.x_to_time(p.0)),
            Some(Grab::Head) => self.jump(self.x_to_time(p.0).clamp(self.edit.from, self.edit.to)),
            Some(Grab::CamBubble) => {
                let (nx, ny) = self.norm_on_video(p);
                self.edit.cam.meta.x = nx.clamp(0.06, 0.94);
                self.edit.cam.meta.y = ny.clamp(0.06, 0.94);
            }
            Some(Grab::CropDrag(start)) => {
                let (x0, y0) = self.norm_on_video(start);
                let (x1, y1) = self.norm_on_video(p);
                let (a, b) = (x0.min(x1), y0.min(y1));
                let (w, h) = ((x0 - x1).abs().max(0.08), (y0 - y1).abs().max(0.08));
                self.edit.crop = [a, b, w.min(1.0 - a), h.min(1.0 - b)];
            }
            Some(Grab::DrawOverlay(start)) => {
                let (x0, y0) = self.norm_on_video(start);
                let (x1, y1) = self.norm_on_video(p);
                if let Some(idx) = self.sel_overlay
                    && let Some(ov) = self.edit.overlays.get_mut(idx)
                {
                    if matches!(ov.kind, OverlayKind::Arrow) {
                        ov.rect = [x0, y0, x1, y1];
                    } else {
                        let (a, b) = (x0.min(x1), y0.min(y1));
                        ov.rect = [a, b, (x0 - x1).abs().max(0.03), (y0 - y1).abs().max(0.03)];
                    }
                }
            }
            None => {}
        }
    }

    // ---- Top bar (clean 44px Shottr-style row) ----
    fn bar(&mut self, ui: &mut Ui, c: &Canvas, a: RectF) {
        let t = self.theme;
        let bar = RectF::new(0.0, 0.0, a.w, TOP);
        ui.cover(bar);
        c.fill(bar, t.surface);
        c.fill(RectF::new(0.0, TOP - 1.0, a.w, 1.0), alpha(t.border, 0.7));
        self.controls.clear();
        let y = (TOP - 36.0) / 2.0;
        let mut x = 12.0;
        let free = self.busy.is_none();
        let mut list = vec![];
        let place = |w: f32, x: &mut f32, list: &mut Vec<RectF>| {
            let r = RectF::new(*x, y, w, 36.0);
            *x += w;
            list.push(r);
            r
        };
        let gap = |x: &mut f32| {
            c.fill(RectF::new(*x + 4.0, y + 9.0, 1.0, 18.0), t.border);
            *x += 9.0;
        };

        // Left: export & share actions
        if ui.tool(c, place(34.0, &mut x, &mut list), &t, "content_copy", 0.0, false, free, &format!("{} (Ctrl+C)", tr("Copy file"))) {
            self.export(true, None);
        }
        if ui.tool(c, place(34.0, &mut x, &mut list), &t, "save", 0.0, false, free, &format!("{} (Ctrl+S)", tr("Save a new file"))) {
            self.export(false, None);
        }
        let sr = place(34.0, &mut x, &mut list);
        if ui.tool(c, sr, &t, "cloud_upload", 0.0, self.panel == Panel::Share, free, &tr("Share / Upload")) {
            self.open_panel(Panel::Share, sr.cx());
        }
        if ui.tool(c, place(34.0, &mut x, &mut list), &t, "folder_open", 0.0, false, true, &tr("Show in folder")) {
            output::show_in_folder(self.made.as_ref().map_or(&self.clip.path, |m| &m.1));
        }
        gap(&mut x);

        // Center: editing & pro studio tools
        if ui.tool(c, place(34.0, &mut x, &mut list), &t, "arrow_selector_tool", 0.0, self.tool == Tool::Select && self.panel == Panel::None, true, &tr("Select / Move camera")) {
            self.tool = Tool::Select;
            self.panel = Panel::None;
        }
        let r_crop = place(34.0, &mut x, &mut list);
        if ui.tool(c, r_crop, &t, "crop", 0.0, self.tool == Tool::Crop || self.panel == Panel::Crop, true, &tr("Crop & Rotate")) {
            self.tool = Tool::Crop;
            self.open_panel(Panel::Crop, r_crop.cx());
        }
        let r_blur = place(34.0, &mut x, &mut list);
        if ui.tool(c, r_blur, &t, "blur_on", 0.0, matches!(self.tool, Tool::Blur | Tool::Redact) || self.panel == Panel::Blur, true, &tr("Blur / Redact")) {
            if !matches!(self.tool, Tool::Blur | Tool::Redact) {
                self.tool = Tool::Blur;
            }
            self.open_panel(Panel::Blur, r_blur.cx());
        }
        let r_zoom = place(34.0, &mut x, &mut list);
        if ui.tool(c, r_zoom, &t, "zoom_in", 0.0, self.tool == Tool::Zoom || self.panel == Panel::Zoom, true, &format!("{} (Z)", tr("Zoom keyframes"))) {
            self.tool = Tool::Zoom;
            self.open_panel(Panel::Zoom, r_zoom.cx());
        }
        let r_ann = place(34.0, &mut x, &mut list);
        if ui.tool(c, r_ann, &t, "text_fields", 0.0, matches!(self.tool, Tool::Text | Tool::Arrow | Tool::Highlight) || self.panel == Panel::Annotate, true, &tr("Text, Arrows & Captions")) {
            self.open_panel(Panel::Annotate, r_ann.cx());
        }
        gap(&mut x);

        let r_cam = place(34.0, &mut x, &mut list);
        if ui.tool(c, r_cam, &t, "videocam", 0.0, self.panel == Panel::Camera || self.edit.has_cam(), true, &tr("Face / Phone camera")) {
            self.open_panel(Panel::Camera, r_cam.cx());
        }
        let r_bg = place(34.0, &mut x, &mut list);
        if ui.tool(c, r_bg, &t, "wallpaper", 0.0, self.panel == Panel::Backdrop || self.edit.backdrop.on, true, &tr("Backdrop & Frame")) {
            self.open_panel(Panel::Backdrop, r_bg.cx());
        }
        let r_look = place(34.0, &mut x, &mut list);
        if ui.tool(c, r_look, &t, "auto_fix_high", 0.0, self.panel == Panel::LookAudio || self.edit.voice_enhance || self.edit.has_color_edit(), true, &tr("Color & Audio")) {
            self.open_panel(Panel::LookAudio, r_look.cx());
        }
        let r_out = place(34.0, &mut x, &mut list);
        if ui.tool(c, r_out, &t, "tune", 0.0, self.panel == Panel::Output, true, &tr("Export settings")) {
            self.open_panel(Panel::Output, r_out.cx());
        }
        gap(&mut x);

        if ui.tool(c, place(34.0, &mut x, &mut list), &t, "undo", 0.0, false, !self.undo.is_empty(), &format!("{} (Ctrl+Z)", tr("Undo"))) {
            self.do_undo();
        }
        if ui.tool(c, place(34.0, &mut x, &mut list), &t, "redo", 0.0, false, !self.redo.is_empty(), &format!("{} (Ctrl+Y)", tr("Redo"))) {
            self.do_redo();
        }
        if ui.tool(c, place(34.0, &mut x, &mut list), &t, "image", 0.0, false, true, &format!("{} (E)", tr("Edit this frame"))) {
            self.take_frame();
        }

        self.controls = list;
        let (ow, oh) = self.edit.output_size(self.clip.info.w, self.clip.info.h);
        let mut end = a.w;
        for (v, n, w) in [
            (clock(self.edit.output_duration()), tr("Output"), 74.0),
            (format!("{ow} \u{d7} {oh}"), self.edit.format.key().to_uppercase(), 112.0),
        ] {
            if end - w < x + 8.0 {
                break;
            }
            end -= w;
            c.fill(RectF::new(end, TOP / 2.0 - 10.0, 1.0, 20.0), t.border);
            c.text(&v, RectF::new(end + 12.0, TOP / 2.0 - 16.0, w, 16.0), &readout(), t.ink, Align::Left);
            c.text(&n, RectF::new(end + 12.0, TOP / 2.0 - 1.0, w, 15.0), &ui_font(11.0), t.muted, Align::Left);
        }
    }

    // ---- Floating Inspector Popover (opens cleanly below active top-bar tool) ----
    fn draw_panel(&mut self, ui: &mut Ui, c: &Canvas, a: RectF) {
        if self.panel == Panel::None {
            return;
        }
        let t = self.theme;
        let (pw, ph) = match self.panel {
            Panel::Share => (304.0, if self.last_share_url.is_some() { 268.0 } else { 226.0 }),
            Panel::Crop => (260.0, 152.0),
            Panel::Blur => (270.0, 166.0),
            Panel::Zoom => (304.0, if self.cursor_trail.is_empty() { 294.0 } else { 434.0 }),
            Panel::Annotate => (304.0, 310.0),
            Panel::Camera => (294.0, 314.0),
            Panel::Backdrop => (306.0, 368.0),
            Panel::LookAudio => (304.0, 354.0),
            Panel::Output => (278.0, 224.0),
            Panel::None => return,
        };
        let px = (self.panel_anchor - pw * 0.5).clamp(12.0, (a.w - pw - 12.0).max(12.0));
        let py = TOP + 8.0;
        let p = RectF::new(px, py, pw, ph);
        ui.panel(c, p, &t);
        let x = p.x + 12.0;
        let w = p.w - 24.0;
        let mut y = p.y + 10.0;

        match self.panel {
            Panel::Share => {
                let signed = crate::upload::google_signed_in();
                // Two primary Recordly-style Publish cards: Share link vs Save to device
                let cw = (w - 8.0) / 2.0;
                let c1 = RectF::new(x, y, cw, 54.0);
                let c2 = RectF::new(x + cw + 8.0, y, cw, 54.0);
                for (i, (cr, icon, title, sub)) in [
                    (c1, "north_east", "Google Drive", if signed { "1-click link" } else { "Web upload" }),
                    (c2, "save", "Save to device", "Local -edit file"),
                ]
                .into_iter()
                .enumerate()
                {
                    let (hot, _, click) = ui.behave(id(("pubcard", i)), cr, self.busy.is_none());
                    c.rrect(cr, 8.0, if hot { t.selected } else { t.hover });
                    c.frame(cr.inset(0.5), 7.5, 1.0, t.border);
                    c.icon(icon, RectF::new(cr.cx() - 8.0, cr.y + 8.0, 16.0, 16.0), 16.0, 0.0, t.ink);
                    c.text(&tr(title), RectF::new(cr.x + 6.0, cr.y + 26.0, cr.w - 12.0, 14.0), &ui_medium(12.0), t.ink, Align::Center);
                    c.text(&tr(sub), RectF::new(cr.x + 6.0, cr.y + 39.0, cr.w - 12.0, 12.0), &ui_font(10.5), t.muted, Align::Center);
                    if click {
                        self.panel = Panel::None;
                        if i == 0 {
                            self.export(false, Some(ShareTarget::Drive));
                        } else {
                            self.export(false, None);
                        }
                    }
                }
                y += 62.0;
                if ui.row(c, RectF::new(x, y, w, 28.0), &t, Some("play"), &tr("Upload to YouTube"), if signed { "1-click" } else { "Studio" }, false, self.busy.is_none()) {
                    self.panel = Panel::None;
                    self.export(false, Some(ShareTarget::YouTube));
                }
                y += 30.0;
                if ui.row(c, RectF::new(x, y, w, 28.0), &t, Some("north_east"), &tr("Upload to S3 / R2 / B2"), "SigV4", false, self.busy.is_none()) {
                    self.panel = Panel::None;
                    self.export(false, Some(ShareTarget::S3));
                }
                y += 30.0;
                if ui.row(c, RectF::new(x, y, w, 28.0), &t, Some("tune"), &tr("Custom upload command"), "", false, self.busy.is_none()) {
                    self.panel = Panel::None;
                    self.export(false, Some(ShareTarget::Custom));
                }
                y += 34.0;
                if let Some(url) = self.last_share_url.clone() {
                    let ur = RectF::new(x, y, w - 34.0, 28.0);
                    c.rrect(ur, 6.0, t.hover);
                    c.frame(ur.inset(0.5), 5.5, 1.0, t.border);
                    c.text(&url, ur.inset(8.0), &ui_font(11.5), t.muted, Align::Left);
                    if ui.tool(c, RectF::new(x + w - 30.0, y - 2.0, 30.0, 30.0), &t, "content_copy", 0.0, false, true, &tr("Copy link")) {
                        let _ = crate::clip::set_text(&url);
                        self.say(tr("Link copied"));
                    }
                    y += 36.0;
                }
                if ui.button(c, RectF::new(x, y, w, 28.0), &t, &tr("Upload & OAuth Settings"), false, true) {
                    self.panel = Panel::None;
                    crate::settings::open();
                }
            }
            Panel::Crop => {
                c.text(&tr("Drag on the video to crop"), RectF::new(x, y, w, 20.0), &ui_font(12.0), t.muted, Align::Left);
                y += 26.0;
                let bw = (w - 8.0) / 3.0;
                if ui.button(c, RectF::new(x, y, bw, 30.0), &t, &tr("Rotate 90°"), false, true) {
                    self.snapshot();
                    self.edit.rotate = (self.edit.rotate + 1) % 4;
                }
                if ui.button(c, RectF::new(x + bw + 4.0, y, bw, 30.0), &t, &tr("Flip H"), self.edit.flip_h, true) {
                    self.snapshot();
                    self.edit.flip_h = !self.edit.flip_h;
                }
                if ui.button(c, RectF::new(x + (bw + 4.0) * 2.0, y, bw, 30.0), &t, &tr("Flip V"), self.edit.flip_v, true) {
                    self.snapshot();
                    self.edit.flip_v = !self.edit.flip_v;
                }
                y += 38.0;
                let bw2 = (w - 6.0) / 2.0;
                if ui.button(c, RectF::new(x, y, bw2, 28.0), &t, &tr("Reset crop"), false, self.edit.is_cropped()) {
                    self.snapshot();
                    self.edit.crop = [0.0, 0.0, 1.0, 1.0];
                }
                if ui.button(c, RectF::new(x + bw2 + 6.0, y, bw2, 28.0), &t, &tr("Done"), true, true) {
                    self.tool = Tool::Select;
                    self.panel = Panel::None;
                }
            }
            Panel::Blur => {
                let bw = (w - 6.0) / 2.0;
                if ui.button(c, RectF::new(x, y, bw, 28.0), &t, &tr("Blur box"), self.tool == Tool::Blur, true) {
                    self.tool = Tool::Blur;
                }
                if ui.button(c, RectF::new(x + bw + 6.0, y, bw, 28.0), &t, &tr("Solid hide"), self.tool == Tool::Redact, true) {
                    self.tool = Tool::Redact;
                }
                y += 36.0;
                ui.toggle(c, RectF::new(x, y, w, 28.0), &t, &tr("Whole video"), &mut self.overlay_whole);
                y += 32.0;
                c.text(&tr("Drag on the video to hide an area"), RectF::new(x, y, w, 18.0), &ui_font(12.0), t.muted, Align::Left);
                y += 26.0;
                let has_ov = !self.edit.overlays.is_empty();
                let bw2 = (w - 6.0) / 2.0;
                if ui.button(c, RectF::new(x, y, bw2, 28.0), &t, &tr("Remove last"), false, has_ov) {
                    self.snapshot();
                    self.edit.overlays.pop();
                }
                if ui.button(c, RectF::new(x + bw2 + 6.0, y, bw2, 28.0), &t, &tr("Clear all"), false, has_ov) {
                    self.snapshot();
                    self.edit.overlays.retain(|o| !matches!(o.kind, OverlayKind::Blur | OverlayKind::Redact));
                }
            }
            Panel::Zoom => {
                let bw = (w - 6.0) / 2.0;
                if ui.button(c, RectF::new(x, y, bw, 30.0), &t, &tr("Add zoom (Z)"), true, true) {
                    self.add_zoom_at_playhead();
                }
                if ui.button(c, RectF::new(x + bw + 6.0, y, bw, 30.0), &t, &tr("Auto-zoom clicks"), false, !self.clicks.is_empty()) {
                    self.snapshot();
                    let n = self.edit.apply_auto_zoom(&self.clicks, self.clip.info.length);
                    self.sel_zoom = (n > 0).then_some(0);
                    self.say(format!("{n} {}", tr("zooms created from clicks")));
                }
                y += 38.0;
                // Spring motion preset (Recordly-style Smooth / Snappy / Cinematic)
                let bw3 = (w - 8.0) / 3.0;
                for (i, st) in ZoomStyle::ALL.into_iter().enumerate() {
                    if ui.button(c, RectF::new(x + i as f32 * (bw3 + 4.0), y, bw3, 26.0), &t, &tr(st.label()), self.edit.zoom_style == st, true) {
                        self.edit.zoom_style = st;
                    }
                }
                y += 32.0;
                ui.slider(c, RectF::new(x, y, w, 26.0), &t, &tr("Motion blur"), &mut self.edit.motion_blur, 0.0, 1.0, 0.05);
                y += 28.0;
                if !self.clicks.is_empty() {
                    ui.toggle(c, RectF::new(x, y, w, 24.0), &t, &tr("Click ripple effect"), &mut self.edit.show_clicks);
                    y += 28.0;
                }
                if !self.cursor_trail.is_empty() {
                    c.fill(RectF::new(x, y, w, 1.0), t.border);
                    y += 6.0;
                    ui.toggle(c, RectF::new(x, y, w, 24.0), &t, &tr("Adaptive vector cursor"), &mut self.edit.cursor_smooth);
                    y += 26.0;
                    ui.slider(c, RectF::new(x, y, w, 26.0), &t, &tr("Cursor size"), &mut self.edit.cursor_scale, 0.7, 2.5, 0.05);
                    y += 28.0;
                    ui.slider(c, RectF::new(x, y, w, 26.0), &t, &tr("Zoom scaling"), &mut self.edit.cursor_zoom_scale, 0.0, 1.0, 0.05);
                    y += 28.0;
                    ui.toggle(c, RectF::new(x, y, w, 24.0), &t, &tr("Velocity sway"), &mut self.edit.cursor_sway);
                    y += 26.0;
                    ui.toggle(c, RectF::new(x, y, w, 24.0), &t, &tr("Auto-hide when idle"), &mut self.edit.cursor_idle_hide);
                    y += 28.0;
                }
                if let Some(idx) = self.sel_zoom
                    && let Some(z) = self.edit.zooms.get_mut(idx)
                {
                    let mut sc = z.scale;
                    ui.slider(c, RectF::new(x, y, w, 26.0), &t, &tr("Scale"), &mut sc, 1.2, 3.0, 0.05);
                    z.scale = sc;
                    y += 28.0;
                    let mut dur = (z.to - z.from) as f32;
                    ui.slider(c, RectF::new(x, y, w, 26.0), &t, &tr("Duration (s)"), &mut dur, 0.8, 12.0, 0.1);
                    z.to = (z.from + dur as f64).min(self.clip.info.length);
                    y += 30.0;
                    c.text(&tr("Click on the video to set zoom focus"), RectF::new(x, y, w, 18.0), &ui_font(12.0), t.muted, Align::Left);
                    y += 22.0;
                    if ui.button(c, RectF::new(x, y, w, 28.0), &t, &tr("Delete selected zoom"), false, true) {
                        self.snapshot();
                        self.edit.zooms.remove(idx);
                        self.sel_zoom = None;
                    }
                } else {
                    c.text(
                        &if self.clicks.is_empty() {
                            tr("Add a zoom, then click the video to focus")
                        } else {
                            format!("{} {}", self.clicks.len(), tr("recorded clicks ready for Auto-zoom"))
                        },
                        RectF::new(x, y + 6.0, w, 34.0),
                        &ui_font(12.0),
                        t.muted,
                        Align::Left,
                    );
                }
            }
            Panel::Annotate => {
                let bw = (w - 8.0) / 3.0;
                if ui.button(c, RectF::new(x, y, bw, 28.0), &t, &tr("Text"), self.tool == Tool::Text, true) {
                    self.tool = Tool::Text;
                }
                if ui.button(c, RectF::new(x + bw + 4.0, y, bw, 28.0), &t, &tr("Arrow"), self.tool == Tool::Arrow, true) {
                    self.tool = Tool::Arrow;
                }
                if ui.button(c, RectF::new(x + (bw + 4.0) * 2.0, y, bw, 28.0), &t, &tr("Highlight"), self.tool == Tool::Highlight, true) {
                    self.tool = Tool::Highlight;
                }
                y += 34.0;
                ui.field(c, RectF::new(x, y, w, 28.0), &t, id("vid_text"), &mut self.draft_text, &tr("Callout text"));
                y += 34.0;
                // Color swatches
                const COLORS: [u32; 6] = [0xf4f4f5, 0xfacc15, 0x38bdf8, 0x4ade80, 0xf97316, 0xef4444];
                let sw = w / COLORS.len() as f32;
                for (i, &col) in COLORS.iter().enumerate() {
                    let sr = RectF::new(x + i as f32 * sw, y, sw, 22.0).inset(3.0);
                    let (_, _, click) = ui.behave(id(("vcol", i)), sr, true);
                    c.rrect(sr, 4.0, rgb(col));
                    if self.overlay_color == col {
                        c.frame(sr.inset(-1.5), 5.0, 1.5, t.ink);
                    }
                    if click {
                        self.overlay_color = col;
                    }
                }
                y += 28.0;
                ui.toggle(c, RectF::new(x, y, w, 26.0), &t, &tr("Show for whole video"), &mut self.overlay_whole);
                y += 32.0;
                c.fill(RectF::new(x, y, w, 1.0), t.border);
                y += 8.0;
                c.text(&format!("{} ({})", tr("Captions"), self.edit.captions.len()), RectF::new(x, y, w, 18.0), &ui_font(12.0), t.ink, Align::Left);
                y += 22.0;
                let bw2 = (w - 6.0) / 2.0;
                if ui.button(c, RectF::new(x, y, bw2, 28.0), &t, &tr("Auto caption"), true, self.busy.is_none() && self.clip.info.sound) {
                    self.run_auto_caption();
                }
                if ui.button(c, RectF::new(x + bw2 + 6.0, y, bw2, 28.0), &t, &tr("Burn captions"), self.edit.burn_captions, true) {
                    self.edit.burn_captions = !self.edit.burn_captions;
                }
                y += 34.0;
                ui.field(c, RectF::new(x, y, w - 58.0, 28.0), &t, id("vid_cap"), &mut self.draft_caption, &tr("Add caption at playhead"));
                if ui.button(c, RectF::new(x + w - 54.0, y, 54.0, 28.0), &t, &tr("Add"), false, !self.draft_caption.trim().is_empty()) {
                    self.snapshot();
                    let from = self.pos;
                    let to = (self.pos + 3.0).min(self.clip.info.length);
                    self.edit.captions.push(Caption { from, to, text: self.draft_caption.trim().to_string() });
                    self.draft_caption.clear();
                }
                y += 34.0;
                if ui.button(c, RectF::new(x, y, bw2, 26.0), &t, &tr("Import .srt"), false, true) {
                    let h = self.me;
                    defer(move || {
                        if let Some(p) = output::ask_file_filter(hwnd(h), "Subtitles (.srt)", "*.srt")
                            && let Ok(txt) = std::fs::read_to_string(&p)
                        {
                            with_view(h, |v| {
                                v.snapshot();
                                v.edit.captions = parse_srt(&txt);
                                v.edit.burn_captions = true;
                                v.say(format!("{} {}", v.edit.captions.len(), tr("captions imported")));
                            });
                        }
                    });
                }
                if ui.button(c, RectF::new(x + bw2 + 6.0, y, bw2, 26.0), &t, &tr("Export .srt"), false, !self.edit.captions.is_empty()) {
                    let h = self.me;
                    let name = self.clip.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                    let srt = format_srt(&self.edit.captions);
                    defer(move || {
                        if let Some(p) = output::ask_save_filter(hwnd(h), &name, "srt", "Subtitles (.srt)", "*.srt") {
                            let r = std::fs::write(&p, srt);
                            with_view(h, |v| match r {
                                Ok(()) => v.say(tr("Saved .srt")),
                                Err(e) => v.say(format!("{e:#}")),
                            });
                        }
                    });
                }
            }
            Panel::Camera => {
                let mut en = self.edit.cam.enabled;
                ui.toggle(c, RectF::new(x, y, w, 28.0), &t, &tr("Show face / phone camera"), &mut en);
                if en != self.edit.cam.enabled {
                    self.snapshot();
                    self.edit.cam.enabled = en;
                    if en {
                        self.seek(self.pos);
                    }
                }
                y += 34.0;
                let bw = (w - 8.0) / 3.0;
                for (i, (sh, lbl)) in [(CameraShape::Circle, "Circle"), (CameraShape::Rounded, "Rounded"), (CameraShape::Phone, "Phone")].into_iter().enumerate() {
                    if ui.button(c, RectF::new(x + i as f32 * (bw + 4.0), y, bw, 28.0), &t, &tr(lbl), self.edit.cam.meta.shape == sh, true) {
                        self.snapshot();
                        self.edit.cam.meta.shape = sh;
                    }
                }
                y += 36.0;
                ui.slider(c, RectF::new(x, y, w, 28.0), &t, &tr("Size"), &mut self.edit.cam.meta.size, 0.14, 0.50, 0.01);
                y += 32.0;
                ui.toggle(c, RectF::new(x, y, w, 26.0), &t, &tr("Mirror horizontally"), &mut self.edit.cam.meta.mirror);
                y += 28.0;
                ui.toggle(c, RectF::new(x, y, w, 26.0), &t, &tr("Soft feathered edge"), &mut self.edit.cam.meta.soft_edge);
                y += 32.0;
                // Per-segment camera layout
                let cur_seg_idx = self.edit.segment_at(self.pos).map(|(i, _)| i).unwrap_or(0);
                let cur_lay = self.edit.segments.get(cur_seg_idx).map_or(CamLayout::Bubble, |s| s.cam);
                c.text(&tr("This segment layout"), RectF::new(x, y, w, 18.0), &ui_font(12.0), t.muted, Align::Left);
                y += 22.0;
                for (i, lay) in CamLayout::ALL.into_iter().enumerate() {
                    if ui.button(c, RectF::new(x + i as f32 * (bw + 4.0), y, bw, 28.0), &t, &tr(lay.label()), cur_lay == lay, true) {
                        self.snapshot();
                        if let Some(seg) = self.edit.segments.get_mut(cur_seg_idx) {
                            seg.cam = lay;
                        }
                    }
                }
                y += 36.0;
                if ui.button(c, RectF::new(x, y, w, 30.0), &t, &tr("Attach phone / webcam video..."), false, true) {
                    let h = self.me;
                    defer(move || {
                        if let Some(p) = output::ask_file_filter(hwnd(h), "Video files", "*.mp4;*.mov;*.webm;*.mkv") {
                            with_view(h, |v| {
                                v.snapshot();
                                v.edit.cam.path = Some(p);
                                v.edit.cam.enabled = true;
                                v.seek(v.pos);
                                v.say(tr("Camera clip attached"));
                            });
                        }
                    });
                }
            }
            Panel::Backdrop => {
                let mut b = self.edit.backdrop.clone();
                let old = b.clone();
                ui.toggle(c, RectF::new(x, y, w, 28.0), &t, &tr("Backdrop"), &mut b.on);
                y += 34.0;
                let sw = w / 6.0;
                for (i, (ga, gz)) in GRADIENTS.iter().enumerate() {
                    let r = RectF::new(x + (i % 6) as f32 * sw, y + (i / 6) as f32 * 32.0, sw, 30.0).inset(2.0);
                    let (_, _, click) = ui.behave(id(("vgrad", i)), r, true);
                    c.gradient_rrect(r, 5.0, (r.x, r.y), (r.r(), r.b()), &[(0.0, rgb(*ga)), (1.0, rgb(*gz))]);
                    if b.from == rgb(*ga) && b.to == rgb(*gz) && !b.clear && b.picture.is_none() {
                        c.frame(r.inset(-1.5), 6.0, 1.5, t.ink);
                    }
                    if click {
                        b = Backdrop { on: true, from: rgb(*ga), to: rgb(*gz), clear: false, picture: None, ..b };
                    }
                }
                y += 68.0;
                let bw2 = (w - 6.0) / 2.0;
                if ui.button(c, RectF::new(x, y, bw2, 26.0), &t, &tr("Solid dark"), b.on && !b.clear && b.from == rgb(0x18181b), true) {
                    b = Backdrop { on: true, from: rgb(0x18181b), to: rgb(0x18181b), clear: false, picture: None, ..b };
                }
                if ui.button(c, RectF::new(x + bw2 + 6.0, y, bw2, 26.0), &t, &tr("Wallpaper image"), b.picture.is_some(), true) {
                    let h = self.me;
                    defer(move || {
                        if let Some(p) = output::ask_file_filter(hwnd(h), "Images", "*.png;*.jpg;*.jpeg;*.bmp;*.webp")
                            && let Ok(img) = Image::load(&p)
                        {
                            with_view(h, |v| {
                                v.snapshot();
                                v.edit.backdrop.on = true;
                                v.edit.backdrop.clear = false;
                                v.edit.backdrop.picture = Some(Picture(Arc::new(img)));
                            });
                        }
                    });
                }
                y += 32.0;
                for (label, v, hi) in [("Padding", &mut b.margin, 240.0), ("Corner radius", &mut b.radius, 64.0), ("Shadow", &mut b.shadow, 100.0), ("Angle", &mut b.angle, 360.0)] {
                    ui.slider(c, RectF::new(x, y, w, 28.0), &t, &tr(label), v, 0.0, hi, 1.0);
                    y += 30.0;
                }
                const RATIOS: [(&str, f32); 5] = [("Auto", 0.0), ("16:9", 16.0 / 9.0), ("9:16", 9.0 / 16.0), ("1:1", 1.0), ("4:3", 4.0 / 3.0)];
                let rw = (w - 16.0) / 5.0;
                for (i, &(lbl, val)) in RATIOS.iter().enumerate() {
                    if ui.button(c, RectF::new(x + i as f32 * (rw + 4.0), y + 4.0, rw, 26.0), &t, lbl, (b.ratio - val).abs() < 0.01, true) {
                        b.ratio = val;
                    }
                }
                if b != old {
                    self.edit.backdrop = b;
                }
            }
            Panel::LookAudio => {
                c.text(&tr("Color"), RectF::new(x, y, w, 18.0), &ui_font(12.0), t.muted, Align::Left);
                y += 20.0;
                ui.slider(c, RectF::new(x, y, w, 28.0), &t, &tr("Brightness"), &mut self.edit.brightness, -0.4, 0.4, 0.02);
                y += 30.0;
                ui.slider(c, RectF::new(x, y, w, 28.0), &t, &tr("Contrast"), &mut self.edit.contrast, 0.5, 1.8, 0.05);
                y += 30.0;
                ui.slider(c, RectF::new(x, y, w, 28.0), &t, &tr("Saturation"), &mut self.edit.saturation, 0.0, 2.0, 0.05);
                y += 34.0;
                c.fill(RectF::new(x, y, w, 1.0), t.border);
                y += 8.0;
                c.text(&tr("Audio"), RectF::new(x, y, w, 18.0), &ui_font(12.0), t.muted, Align::Left);
                y += 22.0;
                let mut m = self.edit.mute;
                ui.toggle(c, RectF::new(x, y, w, 26.0), &t, &tr("Mute original audio"), &mut m);
                if m != self.edit.mute {
                    self.edit.mute = m;
                    self.mute.store(m, Ordering::Relaxed);
                }
                y += 28.0;
                ui.slider(c, RectF::new(x, y, w, 28.0), &t, &tr("Volume"), &mut self.edit.volume, 0.0, 2.0, 0.05);
                y += 30.0;
                ui.toggle(c, RectF::new(x, y, w, 26.0), &t, &tr("Voice enhance (denoise + level)"), &mut self.edit.voice_enhance);
                y += 28.0;
                let bw2 = (w - 6.0) / 2.0;
                ui.slider(c, RectF::new(x, y, bw2, 26.0), &t, &tr("Fade in"), &mut self.edit.fade_in, 0.0, 2.0, 0.5);
                ui.slider(c, RectF::new(x + bw2 + 6.0, y, bw2, 26.0), &t, &tr("Fade out"), &mut self.edit.fade_out, 0.0, 2.0, 0.5);
                y += 32.0;
                let music_label = self.edit.music.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| tr("Add background music..."));
                if ui.button(c, RectF::new(x, y, if self.edit.music.is_some() { w - 56.0 } else { w }, 28.0), &t, &music_label, self.edit.music.is_some(), true) {
                    let h = self.me;
                    defer(move || {
                        if let Some(p) = output::ask_file_filter(hwnd(h), "Audio files", "*.mp3;*.wav;*.m4a;*.ogg;*.flac") {
                            with_view(h, |v| {
                                v.snapshot();
                                v.edit.music = Some(p);
                            });
                        }
                    });
                }
                if self.edit.music.is_some() {
                    if ui.button(c, RectF::new(x + w - 52.0, y, 52.0, 28.0), &t, &tr("Clear"), false, true) {
                        self.snapshot();
                        self.edit.music = None;
                    }
                    y += 30.0;
                    ui.slider(c, RectF::new(x, y, w, 26.0), &t, &tr("Music vol"), &mut self.edit.music_volume, 0.0, 1.0, 0.05);
                }
            }
            Panel::Output => {
                let kinds: Vec<_> = FORMATS.iter().filter(|f| matches!(f.0, "mp4" | "webm" | "gif" | "mov" | "mkv")).collect();
                let fnames: Vec<String> = kinds.iter().map(|f| f.0.to_uppercase()).collect();
                let fcur = kinds.iter().position(|f| f.1 == self.edit.format).unwrap_or(0);
                if let Some(i) = ui.select(c, RectF::new(x, y, w, 30.0), &t, "vfmt", &tr("Format"), &fnames, fcur, a) {
                    self.edit.format = kinds[i].1;
                }
                y += 38.0;
                let rnames: Vec<String> = ResPreset::ALL.iter().map(|r| tr(r.label())).collect();
                if let Some(i) = ui.select(c, RectF::new(x, y, w, 30.0), &t, "vres", &tr("Resolution"), &rnames, self.edit.resolution.index(), a) {
                    self.edit.resolution = ResPreset::ALL[i];
                }
                y += 38.0;
                let pnames: Vec<String> = FpsPreset::ALL.iter().map(|r| tr(r.label())).collect();
                if let Some(i) = ui.select(c, RectF::new(x, y, w, 30.0), &t, "vfps", &tr("Frame rate"), &pnames, self.edit.fps_out.index(), a) {
                    self.edit.fps_out = FpsPreset::ALL[i];
                }
                y += 38.0;
                let qnames: Vec<String> = QualityPreset::ALL.iter().map(|r| tr(r.label())).collect();
                if let Some(i) = ui.select(c, RectF::new(x, y, w, 30.0), &t, "vqual", &tr("Quality"), &qnames, self.edit.quality.index(), a) {
                    self.edit.quality = QualityPreset::ALL[i];
                }
                y += 40.0;
                let (ow, oh) = self.edit.output_size(self.clip.info.w, self.clip.info.h);
                c.text(&format!("{} {ow}x{oh} · {}", tr("Export:"), clock(self.edit.output_duration())), RectF::new(x, y, w, 18.0), &ui_font(12.0), t.muted, Align::Left);
            }
            Panel::None => {}
        }
    }

    fn add_zoom_at_playhead(&mut self) {
        self.snapshot();
        let from = self.pos.clamp(self.edit.from, (self.edit.to - 0.8).max(self.edit.from));
        let to = (from + 2.8).min(self.edit.to);
        self.edit.zooms.push(ZoomKey { from, to, cx: 0.5, cy: 0.5, scale: 1.75 });
        self.sel_zoom = Some(self.edit.zooms.len() - 1);
    }

    // ---- Bottom Multi-Track Timeline (Transport + Filmstrip + Waveform + Keyframes) ----
    fn foot(&mut self, ui: &mut Ui, c: &Canvas, a: RectF, s: f32) {
        let t = self.theme;
        let f = RectF::new(0.0, a.h - FOOT, a.w, FOOT);
        c.fill(f, t.surface);
        c.fill(RectF::new(0.0, f.y, f.w, 1.0), t.border);

        // Row 1: Transport & segment quick controls (36px)
        let ty = f.y + 6.0;
        let mut x = 12.0;
        let play_r = RectF::new(x, ty, 32.0, 28.0);
        ui.cover(play_r);
        if ui.tool(c, play_r, &t, if self.play.is_some() { "pause" } else { "play" }, 0.0, false, true, &format!("{} (Space)", tr("Play"))) {
            self.toggle_play();
        }
        x += 36.0;
        let time_s = format!("{} / {}", clock(self.pos), clock(self.clip.info.length));
        c.text(&time_s, RectF::new(x, ty, 108.0, 28.0), &readout(), t.ink, Align::Left);
        x += 112.0;

        let cur_seg = self.edit.segment_at(self.pos).map(|(i, seg)| (i, seg.cut, seg.speed, seg.cam));
        let seg_cut = cur_seg.is_some_and(|x| x.1);
        let seg_speed = cur_seg.map_or(1.0, |x| x.2);

        let split_r = RectF::new(x, ty, 30.0, 28.0);
        ui.cover(split_r);
        if ui.tool(c, split_r, &t, "content_cut", 0.0, false, true, &format!("{} (S)", tr("Split at playhead"))) {
            self.snapshot();
            if self.edit.split_at(self.pos) {
                self.say(tr("Split"));
            }
        }
        x += 32.0;

        let cut_r = RectF::new(x, ty, 30.0, 28.0);
        ui.cover(cut_r);
        if ui.tool(c, cut_r, &t, "delete", 0.0, seg_cut, true, &format!("{} (Del)", tr(if seg_cut { "Restore segment" } else { "Cut segment" }))) {
            if let Some((idx, ..)) = cur_seg {
                self.snapshot();
                if self.edit.toggle_cut(idx) {
                    self.play = None;
                }
            }
        }
        x += 36.0;

        // 1-click Remove Silence
        let sil_r = RectF::new(x, ty, 106.0, 28.0);
        ui.cover(sil_r);
        if ui.button(c, sil_r, &t, &tr("Trim silence"), false, !self.waveform.is_empty()) {
            self.snapshot();
            let n = self.edit.apply_remove_silence(&self.waveform, self.clip.info.length, 0.045, 0.65);
            self.play = None;
            self.say(if n > 0 { format!("{n} {}", tr("silent pauses cut")) } else { tr("No long silences found") });
        }
        x += 112.0;

        // Segment speed selector (cycles cleanly on click)
        let sp_r = RectF::new(x, ty, 78.0, 28.0);
        ui.cover(sp_r);
        if ui.button(c, sp_r, &t, &format!("{seg_speed}x {}", tr("spd")), (seg_speed - 1.0).abs() > 0.01, true) {
            if let Some((idx, ..)) = cur_seg {
                self.snapshot();
                let next_i = (SPEEDS.iter().position(|&v| (v - seg_speed).abs() < 0.01).unwrap_or(1) + 1) % SPEEDS.len();
                self.edit.segments[idx].speed = SPEEDS[next_i];
                self.play = None;
            }
        }
        x += 84.0;

        // Timeline zoom controls on the right
        let zx = a.w - 110.0;
        if zx > x + 8.0 {
            let r_minus = RectF::new(zx, ty, 26.0, 28.0);
            let r_plus = RectF::new(zx + 72.0, ty, 26.0, 28.0);
            ui.cover(RectF::new(zx, ty, 98.0, 28.0));
            if ui.tool(c, r_minus, &t, "horizontal_rule", 0.0, false, self.tl_zoom > 1.01, &tr("Zoom out timeline")) {
                self.zoom_timeline(0.7, self.track.cx());
            }
            c.text(&format!("{:.0}%", self.tl_zoom * 100.0), RectF::new(zx + 26.0, ty, 46.0, 28.0), &ui_font(11.0), t.muted, Align::Center);
            if ui.tool(c, r_plus, &t, "add", 0.0, false, self.tl_zoom < 19.5, &tr("Zoom in timeline")) {
                self.zoom_timeline(1.4, self.track.cx());
            }
        }

        // Row 2: Filmstrip + Segments + Trim Handles (48px)
        let track_dip = RectF::new(16.0, f.y + 42.0, (a.w - 32.0).max(40.0), 48.0);
        self.track = RectF::new(track_dip.x * s, track_dip.y * s, track_dip.w * s, track_dip.h * s);
        let at = |v: f64| self.time_to_x(v, track_dip);
        let (l, e) = (at(self.edit.from).clamp(track_dip.x, track_dip.r()), at(self.edit.to).clamp(track_dip.x, track_dip.r()));

        c.layer(1.0, Some(&c.rrect_geometry(track_dip, 6.0)), || {
            c.fill(track_dip, t.hover);
            let (va, vb) = self.view_span();
            if !self.strip.is_empty() {
                let n = self.strip.len();
                let seg_dur = self.clip.info.length / n as f64;
                for (i, p) in self.strip.iter().enumerate() {
                    let ta = i as f64 * seg_dur;
                    let tb = (i + 1) as f64 * seg_dur;
                    if tb < va || ta > vb {
                        continue;
                    }
                    let xa = at(ta);
                    let xb = at(tb);
                    let cell = RectF::new(xa, track_dip.y, (xb - xa).max(1.0) + 0.5, track_dip.h);
                    let k = (cell.w / p.w as f32).max(cell.h / p.h as f32);
                    let (pw, ph) = (p.w as f32 * k, p.h as f32 * k);
                    c.clip(cell, || c.image(p, RectF::new(cell.cx() - pw * 0.5, cell.cy() - ph * 0.5, pw, ph), 1.0));
                }
            }
            // Dim trimmed-out ends
            for d in [RectF::new(track_dip.x, track_dip.y, (l - track_dip.x).max(0.0), track_dip.h), RectF::new(e, track_dip.y, (track_dip.r() - e).max(0.0), track_dip.h)] {
                c.fill(d, alpha(t.surface, 0.8));
            }
            // Draw segment dividers, cut shading, and speed tags
            for (idx, seg) in self.edit.segments.iter().enumerate() {
                let sa = at(seg.from).max(track_dip.x);
                let sb = at(seg.to).min(track_dip.r());
                if sb <= sa {
                    continue;
                }
                let sr = RectF::new(sa, track_dip.y, sb - sa, track_dip.h);
                if seg.cut {
                    c.fill(sr, alpha(t.surface, 0.82));
                    c.line((sr.x, sr.y + sr.h * 0.5), (sr.r(), sr.y + sr.h * 0.5), 1.5, alpha(RED, 0.85));
                } else if (seg.speed - 1.0).abs() > 0.01 && sr.w > 28.0 {
                    let tag = RectF::new(sr.x + 4.0, sr.y + 4.0, 30.0, 16.0);
                    c.rrect(tag, 4.0, alpha(rgb(0x141416), 0.78));
                    c.text(&format!("{}x", seg.speed), tag, &ui_font(10.0), rgb(0xf4f4f5), Align::Center);
                }
                if idx > 0 && sa > track_dip.x + 1.0 && sa < track_dip.r() - 1.0 {
                    c.fill(RectF::new(sa - 0.5, track_dip.y, 1.5, track_dip.h), alpha(t.ink, 0.65));
                }
            }
        });

        // Trim frame & handles
        let ink = t.ink;
        let frame = RectF::new(l - 8.0, track_dip.y - 2.0, (e - l).max(2.0) + 16.0, track_dip.h + 4.0);
        c.fill(RectF::new(l, frame.y, (e - l).max(0.0), 2.0), ink);
        c.fill(RectF::new(l, frame.b() - 2.0, (e - l).max(0.0), 2.0), ink);
        for hx in [frame.x, e] {
            let g = RectF::new(hx, frame.y, 8.0, frame.h);
            c.rrect(g, 3.0, ink);
            c.rrect(RectF::new(g.cx() - 1.0, g.cy() - 7.0, 2.0, 14.0), 1.0, t.surface);
        }

        // Row 3: Audio Waveform track (24px)
        let wf_r = RectF::new(track_dip.x, track_dip.b() + 5.0, track_dip.w, 22.0);
        c.rrect(wf_r, 4.0, alpha(t.hover, 0.7));
        if !self.waveform.is_empty() {
            let (va, vb) = self.view_span();
            let n = self.waveform.len();
            let len = self.clip.info.length.max(0.1);
            let bar_w = (wf_r.w / (n as f32 / self.tl_zoom as f32)).clamp(1.5, 6.0);
            for (i, &amp) in self.waveform.iter().enumerate() {
                let bt = (i as f64 + 0.5) / n as f64 * len;
                if bt < va || bt > vb {
                    continue;
                }
                let bx = self.time_to_x(bt, wf_r);
                let bh = (amp.sqrt() * (wf_r.h - 4.0)).max(2.0);
                let muted = self.edit.mute || self.edit.segment_at(bt).is_some_and(|(_, s)| s.cut) || bt < self.edit.from || bt > self.edit.to;
                c.rrect(RectF::new(bx - bar_w * 0.4, wf_r.cy() - bh * 0.5, bar_w * 0.8, bh), 1.0, if muted { alpha(t.muted, 0.25) } else { alpha(t.ink, 0.55) });
            }
        }

        // Row 4: Labeled Zoom pills + Overlays & Captions strip (22px)
        let fx_r = RectF::new(track_dip.x, wf_r.b() + 4.0, track_dip.w, 22.0);
        c.rrect(fx_r, 5.0, alpha(t.hover, 0.55));
        for (i, z) in self.edit.zooms.iter().enumerate() {
            let za = self.time_to_x(z.from, fx_r).max(fx_r.x);
            let zb = self.time_to_x(z.to, fx_r).min(fx_r.r());
            if zb > za + 4.0 {
                let zr = RectF::new(za, fx_r.y + 2.0, zb - za, 16.0);
                let col = if self.sel_zoom == Some(i) { rgb(0x3b82f6) } else { alpha(rgb(0x3b82f6), 0.72) };
                c.rrect(zr, 4.0, col);
                if zr.w > 34.0 {
                    c.text(&format!("{:.1}x", z.scale), zr, &Font { family: UI_FONT.into(), size: 10.0, weight: 600, italic: false }, rgb(0xffffff), Align::Center);
                }
            }
        }
        for (i, ov) in self.edit.overlays.iter().enumerate() {
            let (oa, ob) = if ov.whole { (fx_r.x, fx_r.r()) } else { (self.time_to_x(ov.from, fx_r).max(fx_r.x), self.time_to_x(ov.to, fx_r).min(fx_r.r())) };
            if ob > oa + 2.0 {
                let or = RectF::new(oa, fx_r.b() - 5.0, ob - oa, 3.0);
                c.rrect(or, 1.5, if self.sel_overlay == Some(i) { rgb(0xf97316) } else { alpha(rgb(0xf97316), 0.7) });
            }
        }
        for cap in &self.edit.captions {
            let ca = self.time_to_x(cap.from, fx_r).max(fx_r.x);
            let cb = self.time_to_x(cap.to, fx_r).min(fx_r.r());
            if cb > ca + 1.0 {
                c.fill(RectF::new(ca, fx_r.b() - 2.0, cb - ca, 2.0), alpha(t.ink, 0.45));
            }
        }

        // Playhead needle spanning Filmstrip + Waveform + Keyframes
        let px = self.time_to_x(self.pos, track_dip);
        if px >= track_dip.x - 2.0 && px <= track_dip.r() + 2.0 {
            let ph_top = track_dip.y - 5.0;
            let ph_bot = fx_r.b() + 2.0;
            c.rrect(RectF::new(px - 2.0, ph_top, 4.0, ph_bot - ph_top), 2.0, t.surface);
            c.rrect(RectF::new(px - 1.0, ph_top + 1.0, 2.0, ph_bot - ph_top - 2.0), 1.0, ink);
        }
        self.fx_track = RectF::new(fx_r.x * s, fx_r.y * s, fx_r.w * s, fx_r.h * s);
    }

    fn draw(&mut self, c: &Canvas, size: (i32, i32), s: f32) -> bool {
        let t = self.theme;
        let all = RectF::new(0.0, 0.0, size.0 as f32, size.1 as f32);
        c.fill(all, if t.dark { rgb(0x0f0f10) } else { rgb(0xf4f4f5) });
        let mut again = self.play.is_some() || self.busy.is_some();

        // Advance playback (seamlessly hops across cut segments!)
        let mut hop_to = None;
        if let Some(p) = &mut self.play {
            let (f, cf, ended) = p.step();
            self.pos = p.time();
            if f.is_some() {
                self.frame = f;
            }
            if cf.is_some() {
                self.cam_frame = cf;
            }
            if ended {
                hop_to = Some(p.seg_end + 0.02);
                self.play = None;
            }
        }
        if let Some(next_t) = hop_to {
            if let Some(active_t) = self.edit.next_active_time(next_t) {
                self.start_play_at(active_t);
                again = true;
            } else {
                self.pos = self.edit.to;
            }
        }

        // Compute WYSIWYG video canvas area
        let room = RectF::new(16.0 * s, (TOP + 12.0) * s, (all.w - 32.0 * s).max(16.0), (all.h - (TOP + FOOT + 24.0) * s).max(16.0));
        let (ow, oh) = self.edit.output_size(self.clip.info.w, self.clip.info.h);
        let k = (room.w / ow as f32).min(room.h / oh as f32).min(1.0);
        let r = RectF::new((room.cx() - ow as f32 * k * 0.5).round(), (room.cy() - oh as f32 * k * 0.5).round(), (ow as f32 * k).round(), (oh as f32 * k).round());
        self.vid_box = r;

        if self.clip.info.alpha && !self.edit.backdrop.on {
            checker(c, r, 12.0 * s);
        }
        if let Some(f) = &self.frame {
            compose_frame(c, r, f, self.cam_frame.as_ref(), &self.clicks, &self.cursor_trail, self.pos, &self.edit, &self.cache);
        }

        // Interactive tool guides directly on the preview
        if self.tool == Tool::Crop {
            let cr = RectF::new(r.x + self.edit.crop[0] * r.w, r.y + self.edit.crop[1] * r.h, self.edit.crop[2] * r.w, self.edit.crop[3] * r.h);
            c.frame(cr, 0.0, 2.0 * s, t.accent);
        }
        if self.tool == Tool::Zoom
            && let Some(idx) = self.sel_zoom
            && let Some(z) = self.edit.zooms.get(idx)
        {
            let zx = r.x + z.cx * r.w;
            let zy = r.y + z.cy * r.h;
            c.circle((zx, zy), 10.0 * s, alpha(t.accent, 0.35));
            c.frame(RectF::new(zx - 10.0 * s, zy - 10.0 * s, 20.0 * s, 20.0 * s), 10.0 * s, 1.5 * s, t.accent);
        }

        let mut ui = std::mem::take(&mut self.ui);
        let a = RectF::new(0.0, 0.0, all.w / s, all.h / s);
        again |= ui.frame(c, s, |ui, c| {
            self.foot(ui, c, a, s);
            self.bar(ui, c, a);
            self.draw_panel(ui, c, a);
            let note = match (&self.busy, &self.status) {
                (Some((lbl, p)), _) => {
                    let pct = p.load(Ordering::Relaxed) / 10;
                    Some((if pct > 0 { format!("{lbl} {pct}%") } else { format!("{lbl}...") }, 1.0))
                }
                (_, Some((m, since))) => {
                    let ms = since.elapsed().as_millis() as f32;
                    (ms < 3200.0).then(|| (m.clone(), ease(ms / 140.0).min(ease((3200.0 - ms) / 220.0))))
                }
                _ => None,
            };
            if let Some((m, k)) = note {
                ui.animating = true;
                let f = ui_font(13.0);
                let w = c.gpu.measure(&m, &f).0 + 28.0;
                let nr = RectF::new(a.cx() - w * 0.5, TOP + 14.0, w, 32.0);
                c.layer(k, None, || {
                    c.rrect(nr, 8.0, t.surface);
                    c.frame(nr.inset(0.5), 7.5, 1.0, t.border);
                    c.text(&m, nr, &f, t.ink, Align::Center);
                });
            }
        });
        self.ui = ui;
        again
    }

    fn key(&mut self, k: VIRTUAL_KEY, w: &Rc<Window>) {
        let step = if shift() { 1.0 } else { 1.0 / self.clip.info.fps };
        match k {
            VK_S if ctrl() => self.export(false, None),
            VK_C if ctrl() => self.export(true, None),
            VK_Z if ctrl() => self.do_undo(),
            VK_Y if ctrl() => self.do_redo(),
            _ if ctrl() => {}
            VK_SPACE => self.toggle_play(),
            VK_LEFT => self.jump((self.pos - step).max(self.edit.from)),
            VK_RIGHT => self.jump((self.pos + step).min(self.edit.to)),
            VK_HOME => self.jump(self.edit.from),
            VK_END => self.jump(self.edit.to),
            VK_I => {
                self.snapshot();
                self.set_from(self.pos);
            }
            VK_O => {
                self.snapshot();
                self.set_to(self.pos);
            }
            VK_S => {
                self.snapshot();
                if self.edit.split_at(self.pos) {
                    self.say(tr("Split"));
                }
            }
            VK_DELETE | VK_X => {
                if let Some((idx, _)) = self.edit.segment_at(self.pos) {
                    self.snapshot();
                    if self.edit.toggle_cut(idx) {
                        self.play = None;
                    }
                }
            }
            VK_Z => {
                self.tool = Tool::Zoom;
                self.add_zoom_at_playhead();
                self.say(tr("Zoom added"));
            }
            VK_M if self.clip.info.sound => {
                self.edit.mute = !self.edit.mute;
                self.mute.store(self.edit.mute, Ordering::Relaxed);
            }
            VK_E => self.take_frame(),
            VK_ESCAPE => {
                if self.panel != Panel::None {
                    self.panel = Panel::None;
                } else {
                    self.leave(w);
                }
            }
            _ => {}
        }
    }

    fn leave(&mut self, w: &Rc<Window>) {
        self.play = None;
        let done = !self.changed() || self.made.as_ref().is_some_and(|m| m.0 == self.edit);
        if done && self.busy.is_none() {
            self.closed.store(true, Ordering::Relaxed);
            return w.close();
        }
        let (w, closed) = (w.clone(), self.closed.clone());
        defer(move || unsafe {
            let r = MessageBoxW(Some(w.hwnd), &HSTRING::from(tr("Close without saving the changes?")), &HSTRING::from("HyprCapture"), MB_OKCANCEL | MB_ICONWARNING);
            if r == IDOK {
                closed.store(true, Ordering::Relaxed);
                w.close();
            }
        });
    }
}

impl View for VidWin {
    fn paint(&mut self, c: &Canvas, w: &Rc<Window>) -> bool {
        self.draw(c, w.size.get(), w.scale())
    }
    fn event(&mut self, ev: Ev, w: &Rc<Window>) {
        let s = w.scale();
        w.redraw();
        if let Ev::Close = ev {
            return self.leave(w);
        }
        if let Ev::Move(p) = ev {
            self.mouse = p;
            if self.drag.is_some() {
                return self.drag_to(p);
            }
        }
        if let (Ev::Up(Btn::Left), true) = (&ev, self.drag.is_some()) {
            self.drag = None;
            return;
        }
        if self.ui.event(&ev, s) {
            return;
        }
        match ev {
            Ev::Wheel(_, d) => {
                let over_tl = self.mouse.1 >= (w.size.get().1 as f32 - FOOT * s);
                if over_tl {
                    if ctrl() {
                        self.zoom_timeline(if d > 0.0 { 1.25 } else { 0.8 }, self.mouse.0);
                    } else if self.tl_zoom > 1.01 {
                        let vis = self.clip.info.length / self.tl_zoom;
                        self.tl_scroll = (self.tl_scroll - d as f64 * vis * 0.12).clamp(0.0, (self.clip.info.length - vis).max(0.0));
                    }
                }
            }
            Ev::Down(Btn::Left) => {
                // 1. Keyframes strip click
                if self.fx_track.has(self.mouse) {
                    let t = self.x_to_time(self.mouse.0);
                    if let Some((i, z)) = self.edit.zooms.iter().enumerate().find(|(_, z)| t >= z.from && t <= z.to) {
                        self.sel_zoom = Some(i);
                        self.tool = Tool::Zoom;
                        self.jump(z.from);
                        return;
                    }
                    if let Some((i, ov)) = self.edit.overlays.iter().enumerate().find(|(_, o)| o.whole || (t >= o.from && t <= o.to)) {
                        self.sel_overlay = Some(i);
                        self.jump(if ov.whole { t } else { ov.from });
                        return;
                    }
                }
                // 2. Main timeline filmstrip / trim handles click
                let tl_area = RectF::new(self.track.x - 14.0 * s, self.track.y - 8.0 * s, self.track.w + 28.0 * s, self.track.h + 36.0 * s);
                if tl_area.has(self.mouse) {
                    let x = self.mouse.0;
                    let lx = self.time_to_x(self.edit.from, self.track);
                    let rx = self.time_to_x(self.edit.to, self.track);
                    let grab = if (x - (lx - 4.0 * s)).abs() <= 12.0 * s {
                        self.snapshot();
                        Grab::From
                    } else if (x - (rx + 4.0 * s)).abs() <= 12.0 * s {
                        self.snapshot();
                        Grab::To
                    } else {
                        Grab::Head
                    };
                    self.drag = Some(grab);
                    self.drag_to(self.mouse);
                    return;
                }
                // 3. Direct interaction on the video preview canvas
                if self.vid_box.has(self.mouse) {
                    let (nx, ny) = self.norm_on_video(self.mouse);
                    match self.tool {
                        Tool::Select => {
                            // Drag camera bubble if cursor hits it
                            if self.edit.has_cam() && (nx - self.edit.cam.meta.x).hypot(ny - self.edit.cam.meta.y) <= self.edit.cam.meta.size * 0.7 {
                                self.snapshot();
                                self.drag = Some(Grab::CamBubble);
                                return;
                            }
                            if self.panel != Panel::None {
                                self.panel = Panel::None;
                            }
                        }
                        Tool::Crop => {
                            self.snapshot();
                            self.drag = Some(Grab::CropDrag(self.mouse));
                        }
                        Tool::Zoom => {
                            if let Some(idx) = self.sel_zoom
                                && idx < self.edit.zooms.len()
                            {
                                self.snapshot();
                                let z = &mut self.edit.zooms[idx];
                                z.cx = nx.clamp(0.08, 0.92);
                                z.cy = ny.clamp(0.08, 0.92);
                            } else {
                                self.add_zoom_at_playhead();
                                if let Some(z) = self.edit.zooms.last_mut() {
                                    z.cx = nx.clamp(0.08, 0.92);
                                    z.cy = ny.clamp(0.08, 0.92);
                                }
                            }
                        }
                        Tool::Text => {
                            self.snapshot();
                            let from = self.pos;
                            let to = (self.pos + 3.0).min(self.clip.info.length);
                            let txt = if self.draft_text.trim().is_empty() { "Note".into() } else { self.draft_text.trim().to_string() };
                            self.edit.overlays.push(Overlay { kind: OverlayKind::Text(txt), rect: [nx, ny, 0.2, 0.08], from, to, whole: self.overlay_whole, color: self.overlay_color });
                            self.sel_overlay = Some(self.edit.overlays.len() - 1);
                        }
                        Tool::Blur | Tool::Redact | Tool::Highlight | Tool::Arrow => {
                            self.snapshot();
                            let from = self.pos;
                            let to = (self.pos + 3.0).min(self.clip.info.length);
                            let kind = match self.tool {
                                Tool::Blur => OverlayKind::Blur,
                                Tool::Redact => OverlayKind::Redact,
                                Tool::Highlight => OverlayKind::Highlight,
                                _ => OverlayKind::Arrow,
                            };
                            self.edit.overlays.push(Overlay { kind, rect: [nx, ny, 0.03, 0.03], from, to, whole: self.overlay_whole, color: self.overlay_color });
                            self.sel_overlay = Some(self.edit.overlays.len() - 1);
                            self.drag = Some(Grab::DrawOverlay(self.mouse));
                        }
                    }
                }
            }
            Ev::Key(k) => self.key(k, w),
            _ => {}
        }
    }
    fn cursor(&self) -> windows::core::PCWSTR {
        if self.ui.hand {
            IDC_HAND
        } else if matches!(self.tool, Tool::Crop | Tool::Blur | Tool::Redact | Tool::Highlight | Tool::Arrow | Tool::Zoom) && self.vid_box.has(self.mouse) {
            IDC_CROSS
        } else {
            IDC_ARROW
        }
    }
    fn moves_window(&self, p: P, s: f32) -> bool {
        let p = (p.0 / s, p.1 / s);
        p.1 < TOP && !self.controls.iter().any(|r| r.has(p))
    }
}
