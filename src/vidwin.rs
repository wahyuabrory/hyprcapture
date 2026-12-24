//! A small editor for recordings: trim, speed, sound, format. The source file never changes.
use crate::capture::{cursor_pos, monitors};
use crate::config::*;
use crate::editor::{TOP, window_theme};
use crate::gfx::*;
use crate::i18n::tr;
use crate::img::{Image, Rect};
use crate::output;
use crate::record;
use crate::ui::*;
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
use windows::Win32::Media::Audio::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::HSTRING;

const FOOT: f32 = 88.0;
const SPEEDS: [f64; 5] = [0.5, 1.0, 1.5, 2.0, 4.0];
const PICTURES: usize = 14;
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
fn clock(t: f64) -> String {
    let t = (t * 10.0).round() / 10.0;
    format!("{}:{:04.1}", (t / 60.0) as u32, t % 60.0)
}
pub fn is_video(p: &Path) -> bool {
    let e = p.extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase());
    // An animated webp and a still one have the same name, so webp stays a picture.
    e != "webp" && FORMATS.iter().any(|f| f.0 == e)
}
fn still(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gif") || e.eq_ignore_ascii_case("apng"))
}
/// Read the facts from the text that FFmpeg prints about its input.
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
    // Every GIF has a colour format with alpha.
    let alpha = !v.contains("Video: gif") && (v.contains("yuva") || v.contains("bgra") || v.contains("rgba") || s.lines().any(|l| l.trim().to_lowercase().starts_with("alpha_mode") && l.trim().ends_with('1')));
    Ok(Info { w, h, length, fps, sound: s.lines().any(|l| l.contains("Audio:")), alpha })
}
impl Clip {
    /// FFmpeg with this file as its input, from `at` for `len` seconds.
    fn input(&self, at: f64, len: f64) -> Command {
        let mut c = record::command(&self.exe);
        if self.info.alpha && self.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("webm")) {
            // The built-in decoder drops transparency.
            c.args(["-c:v", "libvpx-vp9"]);
        }
        c.args(["-ss", &format!("{at:.4}"), "-t", &format!("{len:.4}"), "-i"]).arg(&self.path);
        c
    }
    fn picture_filter(&self, w: i32, h: i32) -> String {
        format!("scale={w}:{h}{}", if self.info.alpha { ",format=bgra,premultiply=inplace=1" } else { "" })
    }
    fn picture(&self, at: f64, w: i32, h: i32) -> Result<Image> {
        // The last frame starts one frame before the end.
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
    /// Write the selected part to `out`.
    fn export(&self, e: &Edit, out: &Path, tell: &dyn Fn(f32)) -> Result<()> {
        let mut cfg = Config::load().unwrap_or_default();
        (cfg.record_format, cfg.record_codec) = (e.format, Codec::Auto);
        let (w, h) = (self.info.w & !1, self.info.h & !1);
        let alpha = self.info.alpha && record::has_alpha(e.format);
        let enc = record::pick_encoder(&self.exe, &cfg, w, h, alpha)?;
        let len = Duration::from_secs_f64((e.to - e.from) / e.speed);
        let animated = record::animation(e.format);
        let mut c = self.input(e.from, e.to - e.from);
        let mut vf = format!("setpts=(PTS-STARTPTS)/{},crop={w}:{h}:0:0", e.speed);
        if animated {
            // A picture format at a high rate is very large.
            let most = if self.path.extension().is_some_and(|x| x.eq_ignore_ascii_case("gif")) { 50.0 } else { 25.0 };
            vf += &format!(",fps={}", self.info.fps.min(most));
        } else {
            vf += &format!(",fps={}", self.info.fps);
        }
        c.args(["-vf", &vf]).args(record::encoder_args(&enc, &cfg, alpha));
        if self.info.sound && !e.mute && !animated {
            c.args(["-af", &format!("asetpts=PTS-STARTPTS,atempo={}", e.speed)]);
            c.args(if e.format == Format::Webm { ["-c:a", "libopus", "-b:a", "160k"] } else { ["-c:a", "aac", "-b:a", "192k"] });
        } else {
            c.arg("-an");
        }
        if !animated {
            return record::track_progress(c.args(record::container_args(e.format, &enc)).arg(out), len, tell);
        }
        let part = record::Temp(out.with_extension("part.mkv"));
        record::track_progress(c.arg(&part.0), len, &|p| tell(p * 0.3))?;
        record::animate(&self.exe, &part.0, out, &cfg, len, &|p| tell(0.3 + p * 0.7))
    }
}
#[derive(Clone, PartialEq)]
struct Edit {
    from: f64,
    to: f64,
    speed: f64,
    mute: bool,
    format: Format,
}

// ---- playback ----
struct Player {
    child: Child,
    frames: mpsc::Receiver<Vec<u8>>,
    /// The next frame, before its time.
    next: Option<Vec<u8>>,
    count: u32,
    rate: f64,
    size: (i32, i32),
    began: Option<Instant>,
    from: f64,
    speed: f64,
    go: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}
impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Player {
    fn start(clip: &Clip, e: &Edit, at: f64, size: (i32, i32), mute: Arc<AtomicBool>) -> Result<Player> {
        let rate = (clip.info.fps * e.speed).min(60.0);
        let (w, h) = size;
        let vf = format!("setpts=(PTS-STARTPTS)/{},fps={rate},{}", e.speed, clip.picture_filter(w, h));
        let mut child = clip.input(at, e.to - at).args(["-an", "-vf", &vf, "-pix_fmt", "bgra", "-f", "rawvideo", "-"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let mut from = child.stdout.take().context("no output")?;
        let (tx, frames) = mpsc::sync_channel(4);
        std::thread::spawn(move || loop {
            let mut b = vec![0; w as usize * h as usize * 4];
            if from.read_exact(&mut b).is_err() || tx.send(b).is_err() {
                break;
            }
        });
        let (go, stop) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        if clip.info.sound {
            let mut c = clip.input(at, e.to - at);
            c.args(["-vn", "-af", &format!("atempo={}", e.speed), "-f", "s16le", "-ar", "48000", "-ac", "2", "-"]);
            let (go, stop) = (go.clone(), stop.clone());
            std::thread::spawn(move || {
                if let Err(e) = sound(c, &go, &stop, &mute) {
                    crate::log(&format!("video sound: {e:#}"));
                }
            });
        }
        Ok(Player { child, frames, next: None, count: 0, rate, size, began: None, from: at, speed: e.speed, go, stop })
    }
    /// The newest frame that is due, and whether the clip ended.
    fn step(&mut self) -> (Option<Image>, bool) {
        let mut show = None;
        loop {
            if self.next.is_none() {
                match self.frames.try_recv() {
                    Ok(f) => self.next = Some(f),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(_) => return (show, self.time() >= self.from + self.count as f64 / self.rate * self.speed),
                }
            }
            let began = *self.began.get_or_insert_with(Instant::now);
            self.go.store(true, Ordering::Relaxed);
            if (self.count as f64) / self.rate > began.elapsed().as_secs_f64() {
                break;
            }
            self.count += 1;
            show = self.next.take().map(|f| Image::new(self.size.0, self.size.1, f));
        }
        (show, false)
    }
    fn time(&self) -> f64 {
        self.from + self.began.map_or(0.0, |b| b.elapsed().as_secs_f64()) * self.speed
    }
}
/// Play the sound that `c` writes. Starts when `go` is set, so it stays with the picture.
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
            // The driver changes the flags.
            let flags = std::ptr::read_volatile(&raw const heads[i].dwFlags);
            if flags & WHDR_INQUEUE != 0 {
                std::thread::sleep(Duration::from_millis(4));
                continue;
            }
            if left < heads.len() {
                // After the end: wait for the queued parts only.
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

// ---- the window ----
#[derive(Clone, Copy, PartialEq)]
enum Grab {
    From,
    To,
    Head,
}
struct VidWin {
    clip: Clip,
    edit: Edit,
    source: Format,
    ui: Ui,
    theme: Theme,
    me: isize,
    mouse: P,
    pos: f64,
    frame: Option<Image>,
    play: Option<Player>,
    mute: Arc<AtomicBool>,
    strip: Vec<Image>,
    /// The preview size in pixels.
    size: (i32, i32),
    /// A position that waits for its picture, and whether FFmpeg works on one now.
    want: Option<f64>,
    seeking: bool,
    drag: Option<Grab>,
    /// The strip in window pixels.
    track: RectF,
    controls: Vec<RectF>,
    busy: Option<Arc<AtomicU32>>,
    status: Option<(String, Instant)>,
    /// The last exported state, so that Copy does not export twice.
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

/// Open the editor. A GIF or APNG with one picture goes to the picture editor.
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
    // The video fills the space between the two bars.
    let (iw, ih, bars) = (i.w as f32, i.h as f32, (TOP + FOOT) * s);
    let (mw, mh) = (m.work.w as f32 * 0.8, m.work.h as f32 * 0.84);
    let k = (mw / iw).min((mh - bars) / ih).min(1.0);
    let (w, h) = ((iw * k).max(860.0 * s).min(mw).round() as i32, ((ih * k).max(360.0 * s) + bars).min(mh).round() as i32);
    let r = Rect::new(m.work.x + (m.work.w - w) / 2, m.work.y + (m.work.h - h) / 2, w, h);
    let title = format!("{} · HyprCapture", clip.path.file_name().unwrap_or_default().to_string_lossy());
    let v = Rc::new(RefCell::new(VidWin::new(clip.clone())));
    match Window::open(Options { title: &title, rect: r, style: WS_OVERLAPPEDWINDOW, ex: WINDOW_EX_STYLE(0), hdr: m.hdr }, v.clone()) {
        Ok(w) => {
            let h = w.hwnd.0 as isize;
            w.frameless((620.0, 420.0));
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
            // The small pictures come one by one.
            let ui = Remote::new();
            std::thread::spawn(move || {
                let th = 96;
                let tw = ((clip.info.w as f32 / clip.info.h as f32 * th as f32) as i32).clamp(8, 400);
                for n in 0..PICTURES {
                    if closed.load(Ordering::Relaxed) {
                        break;
                    }
                    let Ok(p) = clip.picture((n as f64 + 0.5) / PICTURES as f64 * clip.info.length, tw, th) else { break };
                    ui.run(move || with_view(h, |v| v.strip.push(p)));
                }
            });
        }
        Err(e) => crate::log(&format!("video editor: {e:#}")),
    }
}
impl VidWin {
    fn new(clip: Clip) -> Self {
        let i = &clip.info;
        let k = (1280.0 / i.w as f32).min(720.0 / i.h as f32).min(1.0);
        let size = (((i.w as f32 * k) as i32).max(2), ((i.h as f32 * k) as i32).max(2));
        let ext = clip.path.extension().map_or(String::new(), |e| e.to_string_lossy().to_lowercase());
        let source = FORMATS.iter().find(|f| f.0 == ext).map_or(Format::Mp4, |f| f.1);
        Self {
            edit: Edit { from: 0.0, to: i.length, speed: 1.0, mute: false, format: source },
            source,
            size,
            clip,
            ui: Ui::default(),
            theme: window_theme(),
            me: 0,
            mouse: (0.0, 0.0),
            pos: 0.0,
            frame: None,
            play: None,
            mute: Default::default(),
            strip: vec![],
            want: None,
            seeking: false,
            drag: None,
            track: RectF::default(),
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
    fn changed(&self) -> bool {
        self.edit != Edit { from: 0.0, to: self.clip.info.length, speed: 1.0, mute: false, format: self.source }
    }
    /// Show the picture at `t`. Only the newest position matters.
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
        std::thread::spawn(move || {
            let r = clip.picture(t, w, h);
            ui.run(move || {
                with_view(me, |v| {
                    v.seeking = false;
                    match r {
                        Ok(i) if v.play.is_none() => v.frame = Some(i),
                        Ok(_) => {}
                        Err(e) => v.say(format!("{e:#}")),
                    }
                    v.load();
                })
            });
        });
    }
    fn toggle_play(&mut self) {
        if self.play.take().is_some() {
            return;
        }
        if self.pos < self.edit.from || self.pos >= self.edit.to - 1.5 / self.clip.info.fps {
            self.pos = self.edit.from;
        }
        self.want = None;
        match Player::start(&self.clip, &self.edit, self.pos, self.size, self.mute.clone()) {
            Ok(p) => self.play = Some(p),
            Err(e) => self.say(format!("{e:#}")),
        }
    }
    /// Stop, move, and show the picture.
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
    /// Export when something changed, then give the file to `then`.
    fn export(&mut self, copy: bool) {
        if self.busy.is_some() {
            return;
        }
        if !self.changed() || self.made.as_ref().is_some_and(|m| m.0 == self.edit && m.1.is_file()) {
            let p = if self.changed() { self.made.as_ref().unwrap().1.clone() } else { self.clip.path.clone() };
            return self.finish(copy, p);
        }
        self.play = None;
        let ext = FORMATS.iter().find(|f| f.1 == self.edit.format).map_or("mp4", |f| f.0);
        let stem = self.clip.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let dir = self.clip.path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let out = (1..).map(|n| dir.join(if n == 1 { format!("{stem}-edit.{ext}") } else { format!("{stem}-edit-{n}.{ext}") })).find(|p| !p.exists()).unwrap();
        let part = Arc::new(AtomicU32::new(0));
        self.busy = Some(part.clone());
        let (clip, edit, me, ui) = (self.clip.clone(), self.edit.clone(), self.me, Remote::new());
        std::thread::spawn(move || {
            let r = clip.export(&edit, &out, &|p| part.store((p * 1000.0) as u32, Ordering::Relaxed));
            if r.is_err() {
                // Only the unfinished file of this run.
                let _ = std::fs::remove_file(&out);
            }
            ui.run(move || {
                with_view(me, |v| {
                    v.busy = None;
                    match r {
                        Ok(()) => {
                            v.made = Some((edit, out.clone()));
                            v.finish(copy, out);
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
    fn finish(&mut self, copy: bool, p: PathBuf) {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if !copy {
            return self.say(format!("{} {name}", tr("Saved")));
        }
        match crate::clip::set_file(&p) {
            Ok(()) => self.say(format!("{} {name}", tr("Copied"))),
            Err(e) => self.say(format!("{e:#}")),
        }
    }
    /// Open the picture at the current position in the picture editor, at full size.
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
    fn time_at(&self, x: f32) -> f64 {
        ((x - self.track.x) / self.track.w.max(1.0)).clamp(0.0, 1.0) as f64 * self.clip.info.length
    }
    fn drag_to(&mut self, x: f32) {
        let t = self.time_at(x);
        match self.drag {
            Some(Grab::From) => self.set_from(t),
            Some(Grab::To) => self.set_to(t),
            Some(Grab::Head) => self.jump(t.clamp(self.edit.from, self.edit.to)),
            None => {}
        }
    }
    /// The bar at the top. `a` is the window in DIP.
    fn bar(&mut self, ui: &mut Ui, c: &Canvas, a: RectF) {
        let t = self.theme;
        let bar = RectF::new(0.0, 0.0, a.w, TOP);
        ui.cover(bar);
        c.fill(bar, t.surface);
        c.fill(RectF::new(0.0, TOP - 1.0, a.w, 1.0), alpha(t.border, 0.7));
        self.controls.clear();
        let y = (TOP - 36.0) / 2.0;
        let mut x = 14.0;
        let free = self.busy.is_none();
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
        let mut list = vec![];
        if ui.tool(c, place(36.0, &mut x, &mut list), &t, "content_copy", 0.0, false, free, &format!("{} (Ctrl+C)", tr("Copy file"))) {
            self.export(true);
        }
        if ui.tool(c, place(36.0, &mut x, &mut list), &t, "save", 0.0, false, free, &format!("{} (Ctrl+S)", tr("Save a new file"))) {
            self.export(false);
        }
        if ui.tool(c, place(36.0, &mut x, &mut list), &t, "folder_open", 0.0, false, true, &tr("Show in folder")) {
            output::show_in_folder(self.made.as_ref().map_or(&self.clip.path, |m| &m.1));
        }
        gap(&mut x);
        if ui.tool(c, place(36.0, &mut x, &mut list), &t, "image", 0.0, false, true, &format!("{} (E)", tr("Edit this frame"))) {
            self.take_frame();
        }
        if self.clip.info.sound {
            let on = !self.edit.mute && !record::animation(self.edit.format);
            if ui.tool(c, place(36.0, &mut x, &mut list), &t, "volume_up", 0.0, on, true, &format!("{} (M)", tr("Sound"))) {
                self.toggle_sound();
            }
        }
        gap(&mut x);
        let names: Vec<String> = SPEEDS.iter().map(|s| format!("{s}x")).collect();
        let cur = SPEEDS.iter().position(|s| *s == self.edit.speed).unwrap_or(1);
        let r = place(116.0, &mut x, &mut list);
        if let Some(i) = ui.select(c, r.inset(3.0), &t, "speed", &tr("Speed"), &names, cur, a) {
            self.play = None;
            self.edit.speed = SPEEDS[i];
        }
        let kinds: Vec<_> = FORMATS.iter().filter(|f| matches!(f.0, "mp4" | "webm" | "gif") || f.1 == self.source).collect();
        let names: Vec<String> = kinds.iter().map(|f| f.0.to_uppercase()).collect();
        let cur = kinds.iter().position(|f| f.1 == self.edit.format).unwrap_or(0);
        let r = place(134.0, &mut x, &mut list);
        if let Some(i) = ui.select(c, r.inset(3.0), &t, "format", &tr("Format"), &names, cur, a) {
            self.edit.format = kinds[i].1;
        }
        self.controls = list;
        let mut end = a.w;
        for (v, n, w) in [
            (clock((self.edit.to - self.edit.from) / self.edit.speed), tr("Length"), 76.0),
            (format!("{} \u{d7} {}", self.clip.info.w, self.clip.info.h), tr("Video size"), 112.0),
        ] {
            if end - w < x {
                break;
            }
            end -= w;
            c.fill(RectF::new(end, TOP / 2.0 - 14.0, 1.0, 28.0), t.border);
            c.text(&v, RectF::new(end + 14.0, TOP / 2.0 - 18.0, w, 18.0), &Font { weight: 500, ..ui_font(13.0) }, t.ink, Align::Left);
            c.text(&n, RectF::new(end + 14.0, TOP / 2.0, w, 17.0), &ui_font(12.0), t.muted, Align::Left);
        }
    }
    fn toggle_sound(&mut self) {
        self.edit.mute = !self.edit.mute;
        self.mute.store(self.edit.mute, Ordering::Relaxed);
    }
    /// Play button and the strip with the trim handles.
    fn foot(&mut self, ui: &mut Ui, c: &Canvas, a: RectF, s: f32) {
        let t = self.theme;
        let f = RectF::new(0.0, a.h - FOOT, a.w, FOOT);
        c.fill(f, t.surface);
        c.fill(RectF::new(0.0, f.y, f.w, 1.0), t.border);
        let b = RectF::new(14.0, f.cy() - 20.0, 40.0, 40.0);
        ui.cover(b);
        if ui.tool(c, b, &t, if self.play.is_some() { "pause" } else { "play" }, 0.0, false, true, &format!("{} (Space)", tr("Play"))) {
            self.toggle_play();
        }
        let time = RectF::new(b.r() + 6.0, f.cy() - 18.0, 58.0, 18.0);
        c.text(&clock(self.pos), time, &Font { weight: 500, ..ui_font(13.0) }, t.ink, Align::Left);
        c.text(&clock(self.clip.info.length), time.offset(0.0, 18.0), &ui_font(12.0), t.muted, Align::Left);
        let r = RectF::new(time.r() + 18.0, f.cy() - 26.0, a.w - time.r() - 18.0 - 26.0, 52.0);
        self.track = RectF::new(r.x * s, r.y * s, r.w * s, r.h * s);
        let at = |v: f64| r.x + (v / self.clip.info.length) as f32 * r.w;
        let (l, e) = (at(self.edit.from), at(self.edit.to));
        c.layer(1.0, Some(&c.rrect_geometry(r, 6.0)), || {
            c.fill(r, t.hover);
            let w = r.w / PICTURES as f32;
            for (i, p) in self.strip.iter().enumerate() {
                let cell = RectF::new(r.x + i as f32 * w, r.y, w + 0.5, r.h);
                // Fill the cell and cut what is outside.
                let k = (cell.w / p.w as f32).max(cell.h / p.h as f32);
                let (pw, ph) = (p.w as f32 * k, p.h as f32 * k);
                c.clip(cell, || c.image(p, RectF::new(cell.cx() - pw / 2.0, cell.cy() - ph / 2.0, pw, ph), 1.0));
            }
            for d in [RectF::new(r.x, r.y, l - r.x, r.h), RectF::new(e, r.y, r.r() - e, r.h)] {
                c.fill(d, alpha(t.surface, 0.78));
            }
        });
        let ink = t.ink;
        let frame = RectF::new(l - 9.0, r.y - 2.0, e - l + 18.0, r.h + 4.0);
        c.fill(RectF::new(l, frame.y, e - l, 2.0), ink);
        c.fill(RectF::new(l, frame.b() - 2.0, e - l, 2.0), ink);
        for x in [frame.x, e] {
            let g = RectF::new(x, frame.y, 9.0, frame.h);
            c.rrect(g, 3.0, ink);
            c.rrect(RectF::new(g.cx() - 1.0, g.cy() - 8.0, 2.0, 16.0), 1.0, t.surface);
        }
        let x = at(self.pos).clamp(l, e);
        c.rrect(RectF::new(x - 2.0, r.y - 6.0, 4.0, r.h + 12.0), 2.0, t.surface);
        c.rrect(RectF::new(x - 1.0, r.y - 5.0, 2.0, r.h + 10.0), 1.0, ink);
    }
    /// Draw the whole window. Returns true while something moves.
    fn draw(&mut self, c: &Canvas, size: (i32, i32), s: f32) -> bool {
        let t = self.theme;
        let all = RectF::new(0.0, 0.0, size.0 as f32, size.1 as f32);
        c.fill(all, if t.dark { rgb(0x161618) } else { rgb(0xf7f7f8) });
        let mut again = self.play.is_some() || self.busy.is_some();
        if let Some(p) = &mut self.play {
            let (f, ended) = p.step();
            self.pos = p.time().min(self.edit.to);
            if f.is_some() {
                self.frame = f;
            }
            if ended {
                self.play = None;
                self.pos = self.edit.to;
            }
        }
        let room = RectF::new(0.0, TOP * s, all.w, all.h - (TOP + FOOT) * s);
        let (iw, ih) = (self.clip.info.w as f32, self.clip.info.h as f32);
        let k = (room.w / iw).min(room.h / ih).min(1.0);
        let r = RectF::new((room.cx() - iw * k / 2.0).round(), (room.cy() - ih * k / 2.0).round(), (iw * k).round(), (ih * k).round());
        if self.clip.info.alpha {
            checker(c, r, 12.0 * s);
        }
        if let Some(f) = &self.frame {
            c.image(f, r, 1.0);
        }
        let mut ui = std::mem::take(&mut self.ui);
        let a = RectF::new(0.0, 0.0, all.w / s, all.h / s);
        again |= ui.frame(c, s, |ui, c| {
            self.foot(ui, c, a, s);
            self.bar(ui, c, a);
            let note = match (&self.busy, &self.status) {
                (Some(p), _) => Some((format!("{} {}%", tr("Saving"), p.load(Ordering::Relaxed) / 10), 1.0)),
                (_, Some((m, since))) => {
                    let ms = since.elapsed().as_millis() as f32;
                    (ms < 3000.0).then(|| (m.clone(), ease(ms / 140.0).min(ease((3000.0 - ms) / 220.0))))
                }
                _ => None,
            };
            if let Some((m, k)) = note {
                ui.animating = true;
                let f = ui_font(13.0);
                let w = c.gpu.measure(&m, &f).0 + 28.0;
                let r = RectF::new(a.cx() - w / 2.0, TOP + 16.0, w, 32.0);
                c.layer(k, None, || {
                    c.rrect(r, 8.0, t.surface);
                    c.frame(r.inset(0.5), 7.5, 1.0, t.border);
                    c.text(&m, r, &f, t.ink, Align::Center);
                });
            }
        });
        self.ui = ui;
        again
    }
    fn key(&mut self, k: VIRTUAL_KEY, w: &Rc<Window>) {
        let step = if shift() { 1.0 } else { 1.0 / self.clip.info.fps };
        match k {
            VK_S if ctrl() => self.export(false),
            VK_C if ctrl() => self.export(true),
            _ if ctrl() => {}
            VK_SPACE => self.toggle_play(),
            VK_LEFT => self.jump((self.pos - step).max(self.edit.from)),
            VK_RIGHT => self.jump((self.pos + step).min(self.edit.to)),
            VK_HOME => self.jump(self.edit.from),
            VK_END => self.jump(self.edit.to),
            VK_I => self.set_from(self.pos),
            VK_O => self.set_to(self.pos),
            VK_M if self.clip.info.sound => self.toggle_sound(),
            VK_E => self.take_frame(),
            VK_ESCAPE => self.leave(w),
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
                return self.drag_to(p.0);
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
            Ev::Down(Btn::Left) => {
                let (t, x) = (self.track, self.mouse.0);
                if !RectF::new(t.x - 14.0 * s, t.y - 8.0 * s, t.w + 28.0 * s, t.h + 16.0 * s).has(self.mouse) {
                    return;
                }
                let at = |v: f64| t.x + (v / self.clip.info.length) as f32 * t.w;
                let (l, e) = (at(self.edit.from), at(self.edit.to));
                self.drag = Some(if x >= l - 13.0 * s && x <= l + 2.0 * s {
                    Grab::From
                } else if x >= e - 2.0 * s && x <= e + 13.0 * s {
                    Grab::To
                } else {
                    Grab::Head
                });
                if self.drag == Some(Grab::Head) {
                    self.drag_to(x);
                }
            }
            Ev::Key(k) => self.key(k, w),
            _ => {}
        }
    }
    fn cursor(&self) -> windows::core::PCWSTR {
        let t = self.track;
        if self.drag.is_some_and(|d| d != Grab::Head) {
            return IDC_SIZEWE;
        }
        if self.ui.over() || self.mouse.1 < t.y || self.mouse.1 > t.b() || t.w < 1.0 {
            return self.ui.cursor();
        }
        let near = |v: f64| (t.x + (v / self.clip.info.length) as f32 * t.w - self.mouse.0).abs() < 13.0;
        if near(self.edit.from) || near(self.edit.to) { IDC_SIZEWE } else { IDC_ARROW }
    }
    fn moves_window(&self, p: P, s: f32) -> bool {
        p.1 < TOP * s && !self.controls.iter().any(|r| r.has((p.0 / s, p.1 / s)))
    }
}
