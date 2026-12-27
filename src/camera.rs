//! Face and phone camera capture (DirectShow via FFmpeg) plus a floating Loom-style bubble.
//!
//! Records into a synced `<recording>.cam.mp4` sidecar + `<recording>.cam.json` metadata file
//! while showing a live draggable bubble excluded from screen capture, so the video editor can
//! freely reposition, resize, restyle (Circle / Rounded / Phone), or hide the camera afterward.
use crate::capture::{cursor_pos, monitors};
use crate::config::{CameraShape, Config};
use crate::gfx::*;
use crate::img::{Image, Rect};
use crate::record;
use crate::ui::ease;
use crate::win::*;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::Matrix3x2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CamMeta {
    pub shape: CameraShape,
    /// Center position normalized to the video frame (0..1).
    pub x: f32,
    pub y: f32,
    /// Bubble height as a fraction of the video height (0.12..0.55).
    pub size: f32,
    pub mirror: bool,
}
impl Default for CamMeta {
    fn default() -> Self {
        Self { shape: CameraShape::Circle, x: 0.12, y: 0.82, size: 0.24, mirror: true }
    }
}

pub fn sidecar_video(video: &Path) -> PathBuf {
    let stem = video.file_stem().unwrap_or_default().to_string_lossy();
    video.with_file_name(format!("{stem}.cam.mp4"))
}
pub fn sidecar_meta(video: &Path) -> PathBuf {
    let stem = video.file_stem().unwrap_or_default().to_string_lossy();
    video.with_file_name(format!("{stem}.cam.json"))
}
pub fn sidecar_clicks(video: &Path) -> PathBuf {
    let stem = video.file_stem().unwrap_or_default().to_string_lossy();
    video.with_file_name(format!("{stem}.clicks.json"))
}
pub fn sidecar_cursor(video: &Path) -> PathBuf {
    let stem = video.file_stem().unwrap_or_default().to_string_lossy();
    video.with_file_name(format!("{stem}.cursor.json"))
}

/// Enumerate DirectShow video capture devices (webcams, Camo phone camera, NVIDIA Broadcast, etc.).
pub fn devices(exe: &Path) -> Vec<String> {
    let Ok(out) = Command::new(exe)
        .creation_flags(crate::ocr::NO_WINDOW)
        .args(["-hide_banner", "-list_devices", "true", "-f", "dshow", "-i", "dummy"])
        .stdin(Stdio::null())
        .output()
    else {
        return vec![];
    };
    let s = String::from_utf8_lossy(&out.stderr);
    let mut list = vec![];
    for line in s.lines() {
        if !line.contains("(video)") {
            continue;
        }
        if let Some(a) = line.find('"')
            && let Some(b) = line[a + 1..].find('"')
        {
            let name = line[a + 1..a + 1 + b].trim();
            if !name.is_empty() && name != "screen-capture-recorder" && !list.iter().any(|x| x == name) {
                list.push(name.to_string());
            }
        }
    }
    list
}

/// Live floating preview bubble shown during recording (excluded from screen capture).
struct Bubble {
    frame: Arc<Mutex<Option<Image>>>,
    state: Arc<Mutex<BubbleState>>,
    scale: f32,
    drag: Option<((i32, i32), (i32, i32))>,
    born: Instant,
}
struct BubbleState {
    shape: CameraShape,
    mirror: bool,
    rect: Rect,
}
thread_local!(static LIVE_BUBBLE: RefCell<Option<Rc<Window>>> = const { RefCell::new(None) });

fn bubble_size(shape: CameraShape, base: f32, scale: f32) -> (i32, i32) {
    let b = (base.clamp(110.0, 340.0) * scale).round() as i32;
    match shape {
        CameraShape::Phone => (((b as f32 * 9.0 / 16.0).round() as i32).max(80), b),
        CameraShape::Circle | CameraShape::Rounded => (b, b),
    }
}

impl View for Bubble {
    fn paint(&mut self, c: &Canvas, w: &Rc<Window>) -> bool {
        let (ww, wh) = (w.size.get().0 as f32, w.size.get().1 as f32);
        let st = self.state.lock().unwrap();
        let shape = st.shape;
        let mirror = st.mirror;
        drop(st);

        let k = ease(self.born.elapsed().as_secs_f32() / 0.16);
        let pad = 3.0 * self.scale;
        let r = RectF::new(pad, pad, (ww - 2.0 * pad).max(1.0), (wh - 2.0 * pad).max(1.0));
        let radius = match shape {
            CameraShape::Circle => r.w.min(r.h) * 0.5,
            CameraShape::Rounded => r.w.min(r.h) * 0.2,
            CameraShape::Phone => r.w * 0.16,
        };
        let clip = c.rrect_geometry(r, radius);
        c.layer(k, Some(&clip), || {
            c.fill(r, rgb(0x141416));
            if let Some(img) = self.frame.lock().unwrap().clone() {
                let scale_k = (r.w / img.w as f32).max(r.h / img.h as f32);
                let (dw, dh) = (img.w as f32 * scale_k, img.h as f32 * scale_k);
                let dst = RectF::new(r.cx() - dw * 0.5, r.cy() - dh * 0.5, dw, dh);
                if mirror {
                    let m = Matrix3x2::translation(-r.cx(), -r.cy()) * Matrix3x2::scale(-1.0, 1.0) * Matrix3x2::translation(r.cx(), r.cy());
                    c.with(m, || c.image(&img, dst, 1.0));
                } else {
                    c.image(&img, dst, 1.0);
                }
            }
        });
        // Crisp neutral bezel (slightly thicker on Phone frame).
        let border_w = if shape == CameraShape::Phone { 3.0 * self.scale } else { 1.5 * self.scale };
        c.frame(r, radius, border_w, alpha(rgb(0xf4f4f5), 0.75 * k));
        k < 1.0
    }
    fn event(&mut self, ev: Ev, w: &Rc<Window>) {
        match ev {
            Ev::Down(Btn::Left) => {
                let mut rect = windows::Win32::Foundation::RECT::default();
                unsafe {
                    let _ = GetWindowRect(w.hwnd, &mut rect);
                    SetCapture(w.hwnd);
                }
                self.drag = Some((cursor_pos(), (rect.left, rect.top)));
            }
            Ev::Move(_) if self.drag.is_some() => {
                if let Some((start_c, start_w)) = self.drag {
                    let now = cursor_pos();
                    let nx = start_w.0 + (now.0 - start_c.0);
                    let ny = start_w.1 + (now.1 - start_c.1);
                    let sz = w.size.get();
                    unsafe {
                        let _ = SetWindowPos(w.hwnd, Some(HWND_TOPMOST), nx, ny, sz.0, sz.1, SWP_NOACTIVATE | SWP_NOSIZE);
                    }
                    self.state.lock().unwrap().rect = Rect::new(nx, ny, sz.0, sz.1);
                }
            }
            Ev::Up(Btn::Left) if self.drag.is_some() => {
                self.drag = None;
                unsafe {
                    let _ = ReleaseCapture();
                }
            }
            Ev::Double | Ev::Down(Btn::Right) => {
                // Double-click or right-click cycles Circle -> Rounded -> Phone cleanly.
                let mut st = self.state.lock().unwrap();
                st.shape = match st.shape {
                    CameraShape::Circle => CameraShape::Rounded,
                    CameraShape::Rounded => CameraShape::Phone,
                    CameraShape::Phone => CameraShape::Circle,
                };
                let (nw, nh) = bubble_size(st.shape, 180.0, self.scale);
                let cx = st.rect.x + st.rect.w / 2;
                let cy = st.rect.y + st.rect.h / 2;
                let nx = cx - nw / 2;
                let ny = cy - nh / 2;
                st.rect = Rect::new(nx, ny, nw, nh);
                drop(st);
                unsafe {
                    let _ = SetWindowPos(w.hwnd, Some(HWND_TOPMOST), nx, ny, nw, nh, SWP_NOACTIVATE);
                }
                w.redraw();
            }
            Ev::Timer(_) => w.redraw(),
            _ => {}
        }
    }
}

pub struct CamRecorder {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<Result<()>>>,
    ui: Remote,
    state: Arc<Mutex<BubbleState>>,
    area: Rect,
    meta_path: PathBuf,
    cam_path: PathBuf,
}

impl CamRecorder {
    /// Start lightweight camera capture (640x480 or 360x640 @ 30fps) + live floating bubble.
    pub fn start(exe: PathBuf, device: String, area: Rect, out_video: &Path, cfg: &Config, ui: Remote) -> Result<Self> {
        let cam_path = sidecar_video(out_video);
        let meta_path = sidecar_meta(out_video);
        let shape = cfg.record_camera_shape;
        let mirror = cfg.record_camera_mirror;
        let base_px = cfg.record_camera_size.clamp(110, 340) as f32;

        let mons = monitors();
        let m = mons.iter().find(|m| m.rect.has(area.x + area.w / 2, area.y + area.h / 2)).or(mons.first()).context("no monitor")?;
        let scale = m.scale;
        let (bw, bh) = bubble_size(shape, base_px, scale);
        let margin = (24.0 * scale) as i32;
        let bx = (area.x + margin).clamp(m.work.x + 8, (m.work.r() - bw - 8).max(m.work.x + 8));
        let by = (area.b() - bh - margin).clamp(m.work.y + 8, (m.work.b() - bh - 8).max(m.work.y + 8));
        let init_rect = Rect::new(bx, by, bw, bh);

        let frame: Arc<Mutex<Option<Image>>> = Arc::new(Mutex::new(None));
        let state = Arc::new(Mutex::new(BubbleState { shape, mirror, rect: init_rect }));
        let stop = Arc::new(AtomicBool::new(false));

        // Open floating bubble on UI thread.
        {
            let frame = frame.clone();
            let state = state.clone();
            ui.run(move || {
                let view = Rc::new(RefCell::new(Bubble { frame, state, scale, drag: None, born: Instant::now() }));
                let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED;
                if let Ok(w) = Window::open(Options { title: "HyprCapture camera", rect: init_rect, style: WS_POPUP, ex, hdr: None }, view) {
                    w.exclude_from_capture();
                    w.show(false);
                    w.timer(1, 33);
                    LIVE_BUBBLE.set(Some(w));
                }
            });
        }

        // Capture dimensions: 640x480 keeps CPU/RAM super light while crisp for a face/phone bubble.
        let (cw, ch) = if shape == CameraShape::Phone { (360i32, 640i32) } else { (640i32, 480i32) };
        let fps = cfg.record_fps.clamp(15, 30);
        let enc_cfg = cfg.clone();
        let stop_w = stop.clone();
        let frame_w = frame.clone();
        let cam_out = cam_path.clone();

        let worker = std::thread::spawn(move || -> Result<()> {
            let vf = format!("scale={cw}:{ch}:force_original_aspect_ratio=increase,crop={cw}:{ch},fps={fps}");
            let mut cap = Command::new(&exe)
                .creation_flags(crate::ocr::NO_WINDOW)
                .args(["-hide_banner", "-loglevel", "error", "-f", "dshow", "-rtbufsize", "64M", "-i", &format!("video={device}"), "-vf", &vf, "-pix_fmt", "bgra", "-f", "rawvideo", "-"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .context("Cannot open camera via FFmpeg")?;
            let mut reader = cap.stdout.take().context("camera stdout")?;

            let enc = record::pick_encoder(&exe, &enc_cfg, cw, ch, false).unwrap_or_else(|_| "libx264".into());
            let mut enc_cmd = record::command(&exe);
            enc_cmd.args(["-f", "rawvideo", "-pix_fmt", "bgra", "-s", &format!("{cw}x{ch}"), "-r", &fps.to_string(), "-i", "-"]);
            enc_cmd.args(record::encoder_args(&enc, &enc_cfg, false));
            enc_cmd.args(["-movflags", "+faststart"]).arg(&cam_out);
            let mut writer = enc_cmd.stdin(Stdio::piped()).stderr(Stdio::null()).spawn().context("Cannot start camera encoder")?;
            let mut pipe = writer.stdin.take().unwrap();

            let bytes_per_frame = cw as usize * ch as usize * 4;
            let mut buf = vec![0u8; bytes_per_frame];
            let mut wrote_any = false;

            while !stop_w.load(Ordering::Relaxed) {
                if reader.read_exact(&mut buf).is_err() {
                    break;
                }
                *frame_w.lock().unwrap() = Some(Image::new(cw, ch, buf.clone()));
                if pipe.write_all(&buf).is_err() {
                    break;
                }
                wrote_any = true;
            }
            drop(pipe);
            let _ = cap.kill();
            let _ = cap.wait();
            let _ = writer.wait();
            if !wrote_any {
                let _ = std::fs::remove_file(&cam_out);
                bail!("Camera sent no frames");
            }
            Ok(())
        });

        Ok(Self { stop, worker: Some(worker), ui, state, area, meta_path, cam_path })
    }

    pub fn finish(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.ui.run(|| {
            if let Some(w) = LIVE_BUBBLE.take() {
                w.close();
            }
        });
        if let Some(h) = self.worker.take() {
            if let Ok(Err(e)) = h.join() {
                crate::log(&format!("camera recording: {e:#}"));
            }
        }
        if self.cam_path.is_file() {
            let st = self.state.lock().unwrap();
            let cx = ((st.rect.x + st.rect.w / 2 - self.area.x) as f32 / self.area.w.max(1) as f32).clamp(0.05, 0.95);
            let cy = ((st.rect.y + st.rect.h / 2 - self.area.y) as f32 / self.area.h.max(1) as f32).clamp(0.05, 0.95);
            let sz = (st.rect.h as f32 / self.area.h.max(1) as f32).clamp(0.14, 0.48);
            let meta = CamMeta { shape: st.shape, x: cx, y: cy, size: sz, mirror: st.mirror };
            if let Ok(json) = serde_json::to_string_pretty(&meta) {
                let _ = std::fs::write(&self.meta_path, json);
            }
        }
    }
}

/// Click event recorded during screen capture for 1-click Auto-zoom in the video editor.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ClickEvent {
    pub t: f64,
    pub x: f32,
    pub y: f32,
}

/// Cursor motion sample recorded during capture for Recordly-style spring cursor smoothing, sway & bounce.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct CursorSample {
    pub t: f64,
    pub x: f32,
    pub y: f32,
    pub down: bool,
}
