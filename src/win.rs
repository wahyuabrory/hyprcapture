//! Window host: one DirectComposition swap chain per window, events as an enum.
use crate::gfx::*;
use crate::touch::{DM_POINTERHITTEST, Touchpad};
use anyhow::{Context, Result};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, w};
use windows_numerics::Matrix3x2;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Btn {
    Left,
    Right,
    Middle,
}
#[derive(Clone, Debug)]
pub enum Ev {
    /// Client position in physical pixels.
    Move(P),
    Leave,
    Down(Btn),
    Up(Btn),
    Double,
    /// Notches; positive dy scrolls up.
    Wheel(f32, f32),
    /// Two fingers on a touchpad change the zoom by this factor.
    Pinch(f32),
    Key(VIRTUAL_KEY),
    KeyUp(VIRTUAL_KEY),
    Char(char),
    Focus(bool),
    Timer(usize),
    Close,
    Resize,
    Drop(Vec<PathBuf>),
}
pub trait View {
    /// Return true to paint again on the next frame.
    fn paint(&mut self, c: &Canvas, w: &Rc<Window>) -> bool;
    fn event(&mut self, ev: Ev, w: &Rc<Window>);
    fn cursor(&self) -> PCWSTR {
        IDC_ARROW
    }
    /// A cursor made by the application, in place of `cursor`.
    fn own_cursor(&self) -> Option<HCURSOR> {
        None
    }
    /// A frameless window moves when the user drags it at this point.
    fn moves_window(&self, _p: P, _scale: f32) -> bool {
        false
    }
    fn editor(&mut self) -> Option<&mut crate::editor::Editor> {
        None
    }
}
/// Run `f` on the editor inside a window, if that window still exists.
pub fn with_editor(h: isize, f: impl FnOnce(&mut crate::editor::Editor)) {
    if let Some((w, v)) = entry(HWND(h as *mut _)) {
        if let Some(e) = v.borrow_mut().editor() {
            f(e);
        }
        w.redraw();
    }
}

pub fn ctrl() -> bool {
    unsafe { GetKeyState(VK_CONTROL.0 as i32) < 0 }
}
pub fn shift() -> bool {
    unsafe { GetKeyState(VK_SHIFT.0 as i32) < 0 }
}
pub fn alt() -> bool {
    unsafe { GetKeyState(VK_MENU.0 as i32) < 0 }
}

struct Surface {
    swap: IDXGISwapChain1,
    dc: ID2D1DeviceContext5,
    _dcomp: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}
pub struct Window {
    pub hwnd: HWND,
    pub size: Cell<(i32, i32)>,
    /// SDR white in scRGB units when the window shows on an HDR monitor.
    pub hdr: Option<f32>,
    surface: RefCell<Option<Surface>>,
    tracking: Cell<bool>,
    /// No title bar; the smallest size in DIP.
    bare: Cell<Option<(f32, f32)>>,
    touchpad: RefCell<Option<Rc<Touchpad>>>,
}
type Entry = (Rc<Window>, Rc<RefCell<dyn View>>);
type Job = Box<dyn FnOnce()>;
thread_local! {
    static WINDOWS: RefCell<HashMap<isize, Entry>> = RefCell::new(HashMap::new());
    static JOBS: RefCell<VecDeque<Job>> = RefCell::new(VecDeque::new());
    static HOST: Cell<isize> = const { Cell::new(0) };
}
pub const WM_JOBS: u32 = WM_APP + 1;

/// The hidden main window runs deferred jobs.
pub fn set_host(h: HWND) {
    HOST.set(h.0 as isize);
}
pub fn host() -> HWND {
    HWND(HOST.get() as *mut _)
}
/// Run `f` after the current event, when no view is borrowed.
pub fn defer(f: impl FnOnce() + 'static) {
    JOBS.with_borrow_mut(|j| j.push_back(Box::new(f)));
    unsafe {
        let _ = PostMessageW(Some(host()), WM_JOBS, WPARAM(0), LPARAM(0));
    }
}
pub fn run_jobs() {
    while let Some(j) = JOBS.with_borrow_mut(|j| j.pop_front()) {
        j();
    }
}
/// Send a job from any thread to the UI thread.
#[derive(Clone, Copy)]
pub struct Remote(isize);
impl Remote {
    pub fn new() -> Self {
        Self(HOST.get())
    }
    pub fn run(self, f: impl FnOnce() + Send + 'static) {
        let b: Box<Box<dyn FnOnce() + Send>> = Box::new(Box::new(f));
        unsafe {
            if PostMessageW(Some(HWND(self.0 as *mut _)), WM_REMOTE, WPARAM(Box::into_raw(b) as usize), LPARAM(0)).is_err() {
                crate::log("the UI thread did not accept a job");
            }
        }
    }
}
pub const WM_REMOTE: u32 = WM_APP + 2;
pub fn run_remote(p: WPARAM) {
    let f = unsafe { Box::from_raw(p.0 as *mut Box<dyn FnOnce() + Send>) };
    f();
}

pub struct Options<'a> {
    pub title: &'a str,
    pub rect: crate::img::Rect,
    pub style: WINDOW_STYLE,
    pub ex: WINDOW_EX_STYLE,
    pub hdr: Option<f32>,
}
impl Window {
    /// Create hidden. Call `show` after the first paint is ready.
    pub fn open(o: Options, view: Rc<RefCell<dyn View>>) -> Result<Rc<Window>> {
        unsafe {
            static CLASS: std::sync::Once = std::sync::Once::new();
            let inst: HINSTANCE = GetModuleHandleW(None)?.into();
            CLASS.call_once(|| {
                let wc = WNDCLASSEXW {
                    cbSize: size_of::<WNDCLASSEXW>() as u32,
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(proc),
                    hInstance: inst,
                    hIcon: LoadIconW(Some(inst), PCWSTR(1 as _)).unwrap_or_default(),
                    lpszClassName: w!("HyprCapture"),
                    ..Default::default()
                };
                RegisterClassExW(&wc);
            });
            let r = o.rect;
            let hwnd = CreateWindowExW(o.ex | WS_EX_NOREDIRECTIONBITMAP, w!("HyprCapture"), &HSTRING::from(o.title), o.style, r.x, r.y, r.w, r.h, None, None, Some(inst), None)?;
            let on = BOOL(1);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, (&on as *const BOOL).cast(), 4);
            let mut c = RECT::default();
            GetClientRect(hwnd, &mut c)?;
            let w = Rc::new(Window { hwnd, size: Cell::new((c.right.max(1), c.bottom.max(1))), hdr: o.hdr, surface: RefCell::new(None), tracking: Cell::new(false), bare: Cell::new(None), touchpad: RefCell::new(None) });
            *w.surface.borrow_mut() = Some(w.create_surface()?);
            WINDOWS.with_borrow_mut(|m| m.insert(hwnd.0 as isize, (w.clone(), view)));
            Ok(w)
        }
    }
    fn create_surface(&self) -> Result<Surface> {
        unsafe {
            let g = gpu();
            let (w, h) = self.size.get();
            let f: IDXGIFactory2 = g.dxgi.GetAdapter()?.GetParent()?;
            let d = DXGI_SWAP_CHAIN_DESC1 {
                Width: w as u32,
                Height: h as u32,
                Format: if self.hdr.is_some() { DXGI_FORMAT_R16G16B16A16_FLOAT } else { DXGI_FORMAT_B8G8R8A8_UNORM },
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swap = f.CreateSwapChainForComposition(&g.d3d, &d, None)?;
            if self.hdr.is_some() {
                swap.cast::<IDXGISwapChain3>()?.SetColorSpace1(DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709)?;
            }
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&g.dxgi)?;
            let target = dcomp.CreateTargetForHwnd(self.hwnd, true)?;
            let visual = dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            dcomp.Commit()?;
            let dc = g.d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?.cast()?;
            Ok(Surface { swap, dc, _dcomp: dcomp, _target: target, _visual: visual })
        }
    }
    fn render(self: &Rc<Self>, view: &mut dyn View) -> Result<bool> {
        let s = self.surface.borrow();
        let s = s.as_ref().context("closed")?;
        unsafe {
            let g = gpu();
            let back: IDXGISurface = s.swap.GetBuffer(0)?;
            let p = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_UNKNOWN, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0,
                dpiY: 96.0,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let bmp = s.dc.CreateBitmapFromDxgiSurface(&back, Some(&p))?;
            s.dc.SetTarget(&bmp);
            s.dc.BeginDraw();
            s.dc.SetTransform(&Matrix3x2::identity());
            s.dc.Clear(None);
            let c = Canvas::new(&g, s.dc.clone(), self.hdr);
            let round = self.bare.get().is_some() && !IsZoomed(self.hwnd).as_bool();
            let again = if round {
                let (w, h) = self.size.get();
                let (r, rad) = (RectF::new(0.0, 0.0, w as f32, h as f32), ROUND * self.scale());
                let mut again = false;
                c.layer(1.0, Some(&c.rrect_geometry(r, rad)), || again = view.paint(&c, self));
                c.frame(r.inset(0.5), rad - 0.5, 1.0, alpha(rgb(0x808080), 0.38));
                again
            } else {
                view.paint(&c, self)
            };
            let r = s.dc.EndDraw(None, None);
            s.dc.SetTarget(None);
            r?;
            s.swap.Present(1, DXGI_PRESENT(0)).ok()?;
            Ok(again)
        }
    }
    pub fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.hwnd).max(96) as f32 / 96.0 }
    }
    /// Remove the title bar and its buttons; keep the shadow, the round corners and the resize edges.
    pub fn frameless(&self, min: (f32, f32)) {
        self.bare.set(Some(min));
        unsafe {
            // Windows gives the shadow. The window draws its own edge, because the one of Windows is less round.
            let (corner, none) = (DWMWCP_ROUND, 0xFFFFFFFEu32);
            let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, (&raw const corner).cast(), 4);
            let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_BORDER_COLOR, (&raw const none).cast(), 4);
            let _ = SetWindowPos(self.hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
    /// Let two fingers on a touchpad move in all directions at the same time. Without it, Windows sends wheel steps.
    pub fn free_scroll(&self) {
        match Touchpad::new(self.hwnd) {
            Ok(t) => *self.touchpad.borrow_mut() = Some(Rc::new(t)),
            Err(e) => crate::log(&format!("the touchpad only scrolls on one axis: {e:#}")),
        }
    }
    fn fingers(&self) -> Option<Rc<Touchpad>> {
        self.touchpad.borrow().clone()
    }
    pub fn redraw(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }
    pub fn show(&self, activate: bool) {
        unsafe {
            let _ = ShowWindow(self.hwnd, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
            if activate {
                self.bring_to_front();
            }
        }
        self.redraw();
    }
    /// Reliably bring a window to the foreground (even right after clicking the Windows tray).
    pub fn bring_to_front(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            if GetForegroundWindow() != self.hwnd {
                let key = |up| INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VK_MENU,
                            dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                            ..Default::default()
                        },
                    },
                };
                SendInput(&[key(false), key(true)], size_of::<INPUT>() as i32);
                let _ = SetForegroundWindow(self.hwnd);
            }
            let _ = SetFocus(Some(self.hwnd));
        }
    }
    pub fn place(&self, r: crate::img::Rect) {
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, r.x, r.y, r.w, r.h, SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER);
        }
    }
    pub fn timer(&self, id: usize, ms: u32) {
        unsafe {
            SetTimer(Some(self.hwnd), id, ms, None);
        }
    }
    pub fn close(&self) {
        let h = self.hwnd.0 as isize;
        defer(move || unsafe {
            let _ = DestroyWindow(HWND(h as *mut _));
        });
    }
    /// Keep this window out of every screen capture.
    pub fn exclude_from_capture(&self) {
        // A debug build can show itself in screenshots, to check the interface.
        if cfg!(debug_assertions) && std::env::var_os("HYPRCAPTURE_SHOW").is_some() {
            return;
        }
        unsafe {
            let _ = SetWindowDisplayAffinity(self.hwnd, WDA_EXCLUDEFROMCAPTURE);
        }
    }
}

const REST: usize = 77;
extern "system" fn rest(h: HWND, _: u32, id: usize, _: u32) {
    unsafe {
        let _ = KillTimer(Some(h), id);
    }
    if WINDOWS.with_borrow(|w| w.is_empty()) {
        crate::gfx::rest();
    }
}
fn entry(h: HWND) -> Option<Entry> {
    WINDOWS.with_borrow(|m| m.get(&(h.0 as isize)).cloned())
}
/// Corner radius of a frameless window in DIP.
const ROUND: f32 = 14.0;
fn bare(h: HWND) -> Option<(f32, f32)> {
    entry(h).and_then(|e| e.0.bare.get())
}
pub(crate) fn send(h: HWND, ev: Ev) {
    if let Some((w, v)) = entry(h) {
        // A nested message loop can deliver an event while the view runs; run it later.
        match v.try_borrow_mut() {
            Ok(mut v) => v.event(ev, &w),
            Err(_) => {
                let v = v.clone();
                defer(move || {
                    if let Ok(mut v) = v.try_borrow_mut() {
                        v.event(ev, &w)
                    }
                });
            }
        }
    }
}

extern "system" fn proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let xy = || ((lp.0 & 0xffff) as i16 as f32, ((lp.0 >> 16) & 0xffff) as i16 as f32);
    let button = |b: Btn, down: bool| unsafe {
        if down {
            SetCapture(h);
        } else if wp.0 & 0x13 == 0 {
            let _ = ReleaseCapture();
        }
        send(h, Ev::Move(xy()));
        send(h, if down { Ev::Down(b) } else { Ev::Up(b) });
        LRESULT(0)
    };
    unsafe {
        match m {
            WM_PAINT => {
                let _ = ValidateRect(Some(h), None);
                if let Some((w, v)) = entry(h) {
                    if w.fingers().is_some_and(|t| t.frame()) {
                        w.redraw();
                    }
                    if let Ok(mut v) = v.try_borrow_mut() {
                        match w.render(&mut *v) {
                            Ok(true) => w.redraw(),
                            Ok(false) => {}
                            Err(e) => {
                                crate::log(&format!("paint failed: {e:#}"));
                                w.close();
                            }
                        }
                    }
                }
                LRESULT(0)
            }
            WM_NCCALCSIZE if wp.0 != 0 && bare(h).is_some() => {
                if IsZoomed(h).as_bool() {
                    // A maximized window is larger than the screen by its frame.
                    let r = &mut (*(lp.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0];
                    let dpi = GetDpiForWindow(h);
                    let edge = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
                    let (x, y) = (GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + edge, GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + edge);
                    (r.left, r.right, r.top, r.bottom) = (r.left + x, r.right - x, r.top + y, r.bottom - y);
                }
                LRESULT(0)
            }
            WM_GETMINMAXINFO if bare(h).is_some() => {
                let (x, y) = bare(h).unwrap_or_default();
                let s = GetDpiForWindow(h).max(96) as f32 / 96.0;
                (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: (x * s) as i32, y: (y * s) as i32 };
                LRESULT(0)
            }
            WM_NCHITTEST if bare(h).is_some() => {
                let (x, y) = xy();
                let mut p = POINT { x: x as i32, y: y as i32 };
                let _ = ScreenToClient(h, &mut p);
                let Some((w, v)) = entry(h) else { return LRESULT(HTCLIENT as isize) };
                let ((cw, ch), s) = (w.size.get(), w.scale());
                let e = (6.0 * s) as i32;
                let (l, r, t, b) = (p.x < e, p.x >= cw - e, p.y < e, p.y >= ch - e);
                let edge = match (l, r, t, b) {
                    _ if IsZoomed(h).as_bool() => HTCLIENT,
                    (true, _, true, _) => HTTOPLEFT,
                    (_, true, true, _) => HTTOPRIGHT,
                    (true, _, _, true) => HTBOTTOMLEFT,
                    (_, true, _, true) => HTBOTTOMRIGHT,
                    (true, ..) => HTLEFT,
                    (_, true, ..) => HTRIGHT,
                    (_, _, true, _) => HTTOP,
                    (_, _, _, true) => HTBOTTOM,
                    _ => HTCLIENT,
                };
                if edge == HTCLIENT && v.try_borrow().is_ok_and(|v| v.moves_window((p.x as f32, p.y as f32), s)) {
                    return LRESULT(HTCAPTION as isize);
                }
                LRESULT(edge as isize)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEMOVE => {
                if let Some((w, _)) = entry(h) {
                    if !w.tracking.replace(true) {
                        let _ = TrackMouseEvent(&mut TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: h, dwHoverTime: 0 });
                    }
                }
                send(h, Ev::Move(xy()));
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                if let Some((w, _)) = entry(h) {
                    w.tracking.set(false);
                }
                send(h, Ev::Leave);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => button(Btn::Left, true),
            WM_LBUTTONUP => button(Btn::Left, false),
            WM_RBUTTONDOWN => button(Btn::Right, true),
            WM_RBUTTONUP => button(Btn::Right, false),
            WM_MBUTTONDOWN => button(Btn::Middle, true),
            WM_MBUTTONUP => button(Btn::Middle, false),
            WM_LBUTTONDBLCLK => {
                button(Btn::Left, true);
                send(h, Ev::Double);
                LRESULT(0)
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let d = ((wp.0 >> 16) & 0xffff) as i16 as f32 / 120.0;
                send(h, if m == WM_MOUSEWHEEL { Ev::Wheel(0.0, d) } else { Ev::Wheel(d, 0.0) });
                LRESULT(0)
            }
            DM_POINTERHITTEST => {
                if let Some(t) = entry(h).and_then(|e| e.0.fingers()) {
                    t.take(wp);
                }
                DefWindowProcW(h, m, wp, lp)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                send(h, Ev::Key(VIRTUAL_KEY(wp.0 as u16)));
                if m == WM_SYSKEYDOWN { DefWindowProcW(h, m, wp, lp) } else { LRESULT(0) }
            }
            WM_KEYUP => {
                send(h, Ev::KeyUp(VIRTUAL_KEY(wp.0 as u16)));
                LRESULT(0)
            }
            WM_CHAR => {
                thread_local!(static HIGH: Cell<u16> = const { Cell::new(0) });
                let u = wp.0 as u16;
                if (0xD800..0xDC00).contains(&u) {
                    HIGH.set(u);
                } else {
                    let high = HIGH.take();
                    let units = if (0xDC00..0xE000).contains(&u) { vec![high, u] } else { vec![u] };
                    for c in char::decode_utf16(units).flatten().filter(|c| !c.is_control()) {
                        send(h, Ev::Char(c));
                    }
                }
                LRESULT(0)
            }
            WM_SETFOCUS | WM_KILLFOCUS => {
                send(h, Ev::Focus(m == WM_SETFOCUS));
                LRESULT(0)
            }
            WM_TIMER => {
                send(h, Ev::Timer(wp.0));
                LRESULT(0)
            }
            WM_SETCURSOR if lp.0 & 0xffff == HTCLIENT as isize => {
                if let Some((_, v)) = entry(h) {
                    if let Ok(v) = v.try_borrow() {
                        SetCursor(v.own_cursor().or_else(|| LoadCursorW(None, v.cursor()).ok()));
                    }
                }
                LRESULT(1)
            }
            WM_SIZE => {
                let (cw, ch) = ((lp.0 & 0xffff) as i32, ((lp.0 >> 16) & 0xffff) as i32);
                if let Some((w, _)) = entry(h) {
                    if cw > 0 && ch > 0 && w.size.replace((cw, ch)) != (cw, ch) {
                        if let Some(s) = w.surface.borrow().as_ref() {
                            s.dc.SetTarget(None);
                            if let Err(e) = s.swap.ResizeBuffers(0, cw as u32, ch as u32, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0)) {
                                crate::log(&format!("resize failed: {e}"));
                            }
                        }
                        send(h, Ev::Resize);
                        w.redraw();
                    }
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let r = &*(lp.0 as *const RECT);
                if WINDOW_STYLE(GetWindowLongW(h, GWL_STYLE) as u32).contains(WS_THICKFRAME) {
                    let _ = SetWindowPos(h, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE | SWP_NOZORDER);
                }
                send(h, Ev::Resize);
                LRESULT(0)
            }
            WM_DROPFILES => {
                let d = HDROP(wp.0 as *mut _);
                let n = DragQueryFileW(d, u32::MAX, None);
                let files = (0..n)
                    .map(|i| {
                        let mut b = vec![0u16; DragQueryFileW(d, i, None) as usize + 1];
                        let len = DragQueryFileW(d, i, Some(&mut b));
                        PathBuf::from(String::from_utf16_lossy(&b[..len as usize]))
                    })
                    .collect();
                DragFinish(d);
                send(h, Ev::Drop(files));
                LRESULT(0)
            }
            WM_CLOSE => {
                send(h, Ev::Close);
                LRESULT(0)
            }
            WM_NCDESTROY => {
                // Drop the view after this call; its Drop code can open or close windows.
                if let Some(e) = WINDOWS.with_borrow_mut(|m| m.remove(&(h.0 as isize))) {
                    e.0.surface.borrow_mut().take();
                    e.0.touchpad.borrow_mut().take();
                    defer(move || drop(e));
                    // The last window is gone: give the memory back soon, but not between two captures.
                    if host() != h {
                        SetTimer(Some(host()), REST, 2000, Some(rest));
                    }
                }
                DefWindowProcW(h, m, wp, lp)
            }
            _ => DefWindowProcW(h, m, wp, lp),
        }
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
