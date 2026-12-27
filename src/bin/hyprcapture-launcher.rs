//! Thin GUI-subsystem startup launcher for HyprCapture.
//!
//! Task Scheduler starts tasks with CreateProcessAsUser, which Windows rejects
//! with ERROR_ELEVATION_REQUIRED (740) for binaries marked `uiAccess="true"`.
//! This non-UIAccess launcher starts immediately at logon with no console
//! window and delegates to ShellExecuteW so Appinfo grants UIAccess cleanly.
#![windows_subsystem = "windows"]

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, w};

fn main() {
    let Ok(me) = std::env::current_exe() else {
        std::process::exit(1);
    };
    let exe = me.with_file_name("hyprcapture.exe");
    let dir = me.parent().unwrap_or(std::path::Path::new(""));
    let exe_w = HSTRING::from(exe.as_path());
    let dir_w = HSTRING::from(dir);

    let ok = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let r = ShellExecuteW(None, w!("open"), &exe_w, w!("--background"), &dir_w, SW_HIDE);
        r.0 as isize > 32
    };
    std::process::exit(if ok { 0 } else { 1 });
}
