#![allow(clippy::too_many_arguments)]
mod ann; mod doc; mod capture; mod clip; mod config; mod gfx; mod i18n; mod img; mod ui; mod win;
pub fn log(s: &str) { eprintln!("{s}"); }
fn main() {
    unsafe { let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2); }
    gfx::com_init();
    let m = capture::monitors(); println!("{m:#?}");
    for w in capture::windows(&m) { println!("{} {} {:?} r{}", w.exe, w.class, w.rect, w.radius); }
    let t = std::time::Instant::now();
    for i in capture::grab_monitors(&m, false) { let i = i.unwrap(); println!("{}x{} {:?}", i.w, i.h, t.elapsed()); }
}
