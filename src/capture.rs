//! Monitors, windows, and pixels from Windows Graphics Capture.
use crate::gfx::new_d3d;
use crate::img::{Image, Rect};
use anyhow::{Context, Result, bail};
use half::f16;
use rayon::prelude::*;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Devices::Display::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, PWSTR, factory};

#[derive(Clone, Debug)]
pub struct Monitor {
    pub handle: isize,
    pub rect: Rect,
    pub work: Rect,
    pub scale: f32,
    pub name: String,
    pub primary: bool,
    /// SDR white in scRGB units when HDR output is on.
    pub hdr: Option<f32>,
}
fn from_rect(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
}
pub fn cursor_pos() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn each(h: HMONITOR, _: HDC, _: *mut RECT, p: LPARAM) -> BOOL {
        unsafe {
            let v = &mut *(p.0 as *mut Vec<Monitor>);
            let mut i = MONITORINFOEXW::default();
            i.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(h, &mut i.monitorInfo).as_bool() {
                let (mut x, mut y) = (96, 96);
                let _ = GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut x, &mut y);
                let name = String::from_utf16_lossy(&i.szDevice);
                v.push(Monitor {
                    handle: h.0 as isize,
                    rect: from_rect(i.monitorInfo.rcMonitor),
                    work: from_rect(i.monitorInfo.rcWork),
                    scale: x as f32 / 96.0,
                    name: name.trim_end_matches('\0').into(),
                    primary: i.monitorInfo.dwFlags & 1 != 0,
                    hdr: None,
                });
            }
        }
        BOOL(1)
    }
    let mut v: Vec<Monitor> = vec![];
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(each), LPARAM(&mut v as *mut _ as isize));
        if let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() {
            for a in (0..).map_while(|i| f.EnumAdapters1(i).ok()) {
                for o in (0..).map_while(|i| a.EnumOutputs(i).ok()) {
                    let Some(d) = o.cast::<IDXGIOutput6>().ok().and_then(|o| o.GetDesc1().ok()) else { continue };
                    if d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 {
                        if let Some(m) = v.iter_mut().find(|m| m.handle == d.Monitor.0 as isize) {
                            m.hdr = Some(sdr_white(&m.name).unwrap_or(200.0 / 80.0));
                        }
                    }
                }
            }
        }
    }
    v.sort_by_key(|m| (!m.primary, m.rect.x, m.rect.y));
    v
}
fn sdr_white(name: &str) -> Option<f32> {
    unsafe {
        let (mut np, mut nm) = (0, 0);
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).ok().ok()?;
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).ok().ok()?;
        for p in &paths[..np as usize] {
            let mut s = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            s.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME;
            s.header.size = size_of_val(&s) as u32;
            s.header.adapterId = p.sourceInfo.adapterId;
            s.header.id = p.sourceInfo.id;
            if DisplayConfigGetDeviceInfo(&mut s.header) != 0 || !String::from_utf16_lossy(&s.viewGdiDeviceName).starts_with(name) {
                continue;
            }
            let mut w = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
            w.header.r#type = DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL;
            w.header.size = size_of_val(&w) as u32;
            w.header.adapterId = p.targetInfo.adapterId;
            w.header.id = p.targetInfo.id;
            if DisplayConfigGetDeviceInfo(&mut w.header) == 0 {
                return Some(w.SDRWhiteLevel as f32 / 1000.0);
            }
        }
        None
    }
}

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub rect: Rect,
    pub title: String,
    pub pid: u32,
    pub exe: String,
    /// Physical corner radius.
    pub radius: f32,
    pub fullscreen: bool,
}
pub fn frame_bounds(h: HWND) -> Rect {
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, (&mut r as *mut RECT).cast(), size_of::<RECT>() as u32).is_err() {
            let _ = GetWindowRect(h, &mut r);
        }
    }
    from_rect(r)
}
/// Top-level windows, topmost first.
pub fn windows(mons: &[Monitor]) -> Vec<WindowInfo> {
    unsafe extern "system" fn each(h: HWND, p: LPARAM) -> BOOL {
        unsafe { (*(p.0 as *mut Vec<HWND>)).push(h) };
        BOOL(1)
    }
    let mut hs: Vec<HWND> = vec![];
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut hs as *mut _ as isize));
        let me = GetCurrentProcessId();
        hs.into_iter()
            .filter_map(|h| {
                if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                    return None;
                }
                let mut cloak = 0u32;
                let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut cloak as *mut u32).cast(), 4);
                let ex = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
                let mut pid = 0;
                GetWindowThreadProcessId(h, Some(&mut pid));
                if cloak != 0 || ex.contains(WS_EX_TRANSPARENT) || (pid == me && ex.contains(WS_EX_TOOLWINDOW)) {
                    return None;
                }
                let mut b = [0u16; 256];
                let n = GetClassNameW(h, &mut b) as usize;
                let class = String::from_utf16_lossy(&b[..n]);
                let mut b2 = [0u16; 512];
                let n = GetWindowTextW(h, &mut b2) as usize;
                let title = String::from_utf16_lossy(&b2[..n]);
                let rect = frame_bounds(h);
                if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&class.as_str())
                    || rect.w < 24
                    || rect.h < 24
                    || ex.contains(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW)
                    || (title.is_empty() && (ex.contains(WS_EX_NOACTIVATE) || ex.contains(WS_EX_TOOLWINDOW)))
                {
                    return None;
                }
                let mon = mons.iter().find(|m| m.rect.has(rect.x + rect.w / 2, rect.y + rect.h / 2))?;
                let fullscreen = rect.intersect(&mon.rect) == mon.rect;
                let square = fullscreen || IsZoomed(h).as_bool();
                let mut pref = DWM_WINDOW_CORNER_PREFERENCE::default();
                let _ = DwmGetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, (&mut pref as *mut DWM_WINDOW_CORNER_PREFERENCE).cast(), 4);
                let style = WINDOW_STYLE(GetWindowLongW(h, GWL_STYLE) as u32);
                let radius = match pref {
                    _ if square || pref == DWMWCP_DONOTROUND => 0.0,
                    DWMWCP_ROUNDSMALL => 4.0,
                    DWMWCP_ROUND => 8.0,
                    _ if style.contains(WS_THICKFRAME) || style.contains(WS_CAPTION) => 8.0,
                    _ => 0.0,
                };
                Some(WindowInfo { hwnd: h.0 as isize, rect, title, pid, exe: exe_name(pid), radius: radius * mon.scale, fullscreen })
            })
            .collect()
    }
}
pub fn exe_name(pid: u32) -> String {
    unsafe {
        let Ok(p) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return String::new() };
        let mut b = [0u16; 1024];
        let mut n = b.len() as u32;
        let r = QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut n);
        let _ = CloseHandle(p);
        if r.is_err() {
            return String::new();
        }
        let s = String::from_utf16_lossy(&b[..n as usize]);
        std::path::Path::new(&s).file_stem().unwrap_or_default().to_string_lossy().into()
    }
}
pub fn foreground_meta() -> crate::config::Meta {
    unsafe {
        let h = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let mut b = [0u16; 512];
        let n = GetWindowTextW(h, &mut b) as usize;
        crate::config::Meta { class: exe_name(pid), title: String::from_utf16_lossy(&b[..n]) }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Source {
    Monitor(isize),
    Window(isize),
}
/// A running capture. Use it from the thread that made it.
pub struct Stream {
    d3d: ID3D11Device,
    ctx: ID3D11DeviceContext,
    device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    format: DirectXPixelFormat,
    size: windows::Graphics::SizeInt32,
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    signal: mpsc::Receiver<()>,
    pub closed: mpsc::Receiver<()>,
    monitor: bool,
    hdr: Option<f32>,
}
impl Stream {
    /// A stream with its own device, for a recording.
    pub fn new(src: Source, cursor: bool, hdr: Option<f32>) -> Result<Stream> {
        Self::on(new_d3d()?, src, cursor, hdr)
    }
    fn on((d3d, ctx): (ID3D11Device, ID3D11DeviceContext), src: Source, cursor: bool, hdr: Option<f32>) -> Result<Stream> {
        unsafe {
            let device: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&d3d.cast::<IDXGIDevice>()?)?.cast()?;
            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = match src {
                Source::Monitor(h) => interop.CreateForMonitor(HMONITOR(h as *mut _)),
                Source::Window(h) => interop.CreateForWindow(HWND(h as *mut _)),
            }
            .context("Windows does not permit the capture of this target")?;
            let format = if hdr.is_some() { DirectXPixelFormat::R16G16B16A16Float } else { DirectXPixelFormat::B8G8R8A8UIntNormalized };
            let size = item.Size()?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&device, format, 2, size)?;
            let (tx, signal) = mpsc::sync_channel(1);
            pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
                let _ = tx.try_send(());
                Ok(())
            }))?;
            let (tx, closed) = mpsc::sync_channel(1);
            item.Closed(&TypedEventHandler::new(move |_, _| {
                let _ = tx.try_send(());
                Ok(())
            }))?;
            let session = pool.CreateCaptureSession(&item)?;
            session.SetIsCursorCaptureEnabled(cursor)?;
            let _ = session.SetIsBorderRequired(false);
            session.StartCapture()?;
            Ok(Stream { d3d, ctx, device, pool, session, format, size, staging: None, signal, closed, monitor: matches!(src, Source::Monitor(_)), hdr })
        }
    }
    /// The newest frame, or None when nothing changed within `wait`.
    pub fn next(&mut self, wait: Duration, crop: Option<Rect>) -> Result<Option<Image>> {
        let end = Instant::now() + wait;
        loop {
            let mut frame = None;
            while let Ok(f) = self.pool.TryGetNextFrame() {
                frame = Some(f);
            }
            if let Some(f) = frame {
                let s = f.ContentSize()?;
                let img = self.read(&f, crop)?;
                if s != self.size && s.Width > 0 && s.Height > 0 {
                    self.size = s;
                    self.pool.Recreate(&self.device, self.format, 2, s)?;
                }
                return Ok(Some(img));
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || self.signal.recv_timeout(left).is_err() {
                return Ok(None);
            }
        }
    }
    fn read(&mut self, f: &Direct3D11CaptureFrame, crop: Option<Rect>) -> Result<Image> {
        unsafe {
            let tex: ID3D11Texture2D = f.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
            let mut d = D3D11_TEXTURE2D_DESC::default();
            tex.GetDesc(&mut d);
            let c = f.ContentSize()?;
            let full = Rect::new(0, 0, c.Width.min(d.Width as i32), c.Height.min(d.Height as i32));
            let r = crop.map_or(full, |c| c.intersect(&full));
            if r.empty() {
                bail!("The capture target has no visible pixels");
            }
            let (w, h) = (r.w as u32, r.h as u32);
            if self.staging.as_ref().is_none_or(|s| (s.1, s.2) != (w, h)) {
                let sd = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: d.Format,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    ..Default::default()
                };
                let mut t = None;
                self.d3d.CreateTexture2D(&sd, None, Some(&mut t))?;
                self.staging = Some((t.context("no staging texture")?, w, h));
            }
            let st = &self.staging.as_ref().unwrap().0;
            let b = D3D11_BOX { left: r.x as u32, top: r.y as u32, front: 0, right: r.r() as u32, bottom: r.b() as u32, back: 1 };
            self.ctx.CopySubresourceRegion(st, 0, 0, 0, 0, &tex, 0, Some(&b));
            let mut m = D3D11_MAPPED_SUBRESOURCE::default();
            self.ctx.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
            let bpp = if self.hdr.is_some() { 8 } else { 4 };
            let src = std::slice::from_raw_parts(m.pData.cast::<u8>(), m.RowPitch as usize * (h as usize - 1) + w as usize * bpp);
            let row = w as usize * bpp;
            let opaque = self.monitor;
            let img = match self.hdr {
                None => {
                    let mut out = vec![0u8; row * h as usize];
                    out.par_chunks_mut(row).zip(src.par_chunks(m.RowPitch as usize)).for_each(|(o, s)| {
                        o.copy_from_slice(&s[..row]);
                        if opaque {
                            o.chunks_exact_mut(4).for_each(|p| p[3] = 255);
                        }
                    });
                    Image::new(r.w, r.h, out)
                }
                Some(white) => {
                    let mut out = vec![f16::ZERO; w as usize * 4 * h as usize];
                    out.par_chunks_mut(w as usize * 4).zip(src.par_chunks(m.RowPitch as usize)).for_each(|(o, s)| {
                        for (o, s) in o.iter_mut().zip(s.chunks_exact(2)) {
                            *o = f16::from_le_bytes([s[0], s[1]]);
                        }
                        if opaque {
                            o.chunks_exact_mut(4).for_each(|p| p[3] = f16::ONE);
                        }
                    });
                    Image::from_hdr(r.w, r.h, out, white)
                }
            };
            self.ctx.Unmap(st, 0);
            Ok(img)
        }
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
/// One still picture.
pub fn grab(src: Source, cursor: bool, hdr: Option<f32>) -> Result<Image> {
    Stream::on(still_device()?, src, cursor, hdr)?.next(Duration::from_millis(1500), None)?.context("Windows sent no picture for this target")
}
/// One device for all still pictures. A new device costs about 60 ms and stays out of the way of the interface.
fn still_device() -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    static SHARED: Mutex<Option<(ID3D11Device, ID3D11DeviceContext)>> = Mutex::new(None);
    let mut s = SHARED.lock().unwrap();
    if s.as_ref().is_none_or(|d| unsafe { d.0.GetDeviceRemovedReason() }.is_err()) {
        let d = new_d3d()?;
        unsafe {
            let _ = d.0.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        }
        *s = Some(d);
    }
    Ok(s.clone().unwrap())
}
/// Copy a monitor with GDI. It takes a few milliseconds, but it has no HDR and no cursor.
fn copy_screen(r: Rect) -> Option<Image> {
    unsafe {
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: r.w, biHeight: -r.h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let mut out = None;
        if let Ok(dib) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(dc, dib.into());
            if BitBlt(dc, 0, 0, r.w, r.h, Some(screen), r.x, r.y, SRCCOPY).is_ok() {
                let _ = GdiFlush();
                let src = std::slice::from_raw_parts(bits.cast::<u32>(), r.w as usize * r.h as usize);
                let mut px = vec![0u8; src.len() * 4];
                px.par_chunks_mut(1 << 16).zip(src.par_chunks(1 << 14)).for_each(|(o, s)| o.chunks_exact_mut(4).zip(s).for_each(|(o, s)| o.copy_from_slice(&(s | 0xff00_0000).to_le_bytes())));
                // A program that owns the screen gives a black copy.
                if src.par_iter().any(|p| p & 0xff_ffff != 0) {
                    out = Some(Image::new(r.w, r.h, px));
                }
            }
            SelectObject(dc, old);
            let _ = DeleteObject(dib.into());
        }
        let _ = DeleteDC(dc);
        ReleaseDC(None, screen);
        out
    }
}
/// Every monitor at the same moment.
pub fn grab_monitors(mons: &[Monitor], cursor: bool) -> Vec<Result<Image>> {
    std::thread::scope(|s| {
        let t: Vec<_> = mons
            .iter()
            .map(|m| {
                s.spawn(move || {
                    if let Some(i) = if cursor || m.hdr.is_some() { None } else { copy_screen(m.rect) } {
                        return Ok(i);
                    }
                    crate::gfx::com_init();
                    grab(Source::Monitor(m.handle), cursor, m.hdr)
                })
            })
            .collect();
        t.into_iter().map(|t| t.join().unwrap_or_else(|_| bail!("capture thread failed"))).collect()
    })
}
