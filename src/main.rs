//! HyprCapture for Windows: one tray program that owns the overlay, the editor and the recorder.
#![windows_subsystem = "windows"]
#![allow(clippy::too_many_arguments, clippy::type_complexity)]
mod ann;
mod audio;
mod camera;
mod capture;
mod clip;
mod config;
mod doc;
mod editor;
mod editwin;
mod explorer;
mod fx;
mod fxpanel;
mod gfx;
mod heic;
mod i18n;
mod img;
mod menu;
mod ocr;
mod output;
mod overlay;
mod pdf;
mod pin;
mod pipe;
mod record;
mod script;
mod scroll;
mod settings;
mod thumb;
mod touch;
mod ui;
mod upload;
mod vid_model;
mod vidwin;
mod win;

use anyhow::{Result, bail};
use config::{Config, Mode};
use i18n::tr;
use std::cell::{Cell, RefCell};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

/// Add a line to the log file. The file restarts at 1 MB.
pub fn log(s: &str) {
    let p = config::dir().join("hyprcapture.log");
    let big = std::fs::metadata(&p).is_ok_and(|m| m.len() > 1 << 20);
    let _ = std::fs::create_dir_all(config::dir());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).write(true).append(!big).truncate(big).open(p) {
        let _ = writeln!(f, "{} {s}", config::strftime("%F %T"));
    }
}

const WM_TRAY: u32 = WM_APP + 10;
const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const STARTUP_TASK: &str = r"\HyprCapture\HyprCapture Open at Login";
thread_local! {
    static KEYS: RefCell<Vec<Rc<dyn Fn()>>> = const { RefCell::new(vec![]) };
    /// Shortcuts that another program holds.
    static TAKEN: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
    static TASKBAR: Cell<u32> = const { Cell::new(0) };
}

/// Read "Ctrl+Shift+S".
fn parse_keys(s: &str) -> Result<(HOT_KEY_MODIFIERS, u32)> {
    let mut m = MOD_NOREPEAT;
    let mut key = None;
    for p in s.split('+').map(|p| p.trim().to_lowercase()).filter(|p| !p.is_empty()) {
        let vk = match p.as_str() {
            "ctrl" | "control" => { m |= MOD_CONTROL; continue }
            "shift" => { m |= MOD_SHIFT; continue }
            "alt" => { m |= MOD_ALT; continue }
            "win" | "super" => { m |= MOD_WIN; continue }
            "printscreen" | "prtsc" | "print" => VK_SNAPSHOT,
            "space" => VK_SPACE,
            "tab" => VK_TAB,
            "enter" | "return" => VK_RETURN,
            "esc" | "escape" => VK_ESCAPE,
            "insert" => VK_INSERT,
            "delete" => VK_DELETE,
            "home" => VK_HOME,
            "end" => VK_END,
            "pageup" => VK_PRIOR,
            "pagedown" => VK_NEXT,
            "left" => VK_LEFT,
            "right" => VK_RIGHT,
            "up" => VK_UP,
            "down" => VK_DOWN,
            "pause" => VK_PAUSE,
            "scrolllock" => VK_SCROLL,
            f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u16>().is_ok_and(|n| (1..=24).contains(&n)) => VIRTUAL_KEY(VK_F1.0 + f[1..].parse::<u16>()? - 1),
            c if c.chars().count() == 1 => {
                let v = unsafe { VkKeyScanW(c.encode_utf16().next().unwrap()) };
                if v == -1 {
                    bail!("\"{s}\" has a key that this keyboard does not have");
                }
                VIRTUAL_KEY((v & 0xff) as u16)
            }
            o => bail!("\"{s}\" has an unknown key: {o}"),
        };
        key = Some(vk.0 as u32);
    }
    match key {
        Some(k) => Ok((m, k)),
        None => bail!("\"{s}\" has no key"),
    }
}
/// The name of a key as `parse_keys` reads it. None for a modifier or an unknown key.
pub fn key_name(vk: u32) -> Option<String> {
    let names = ["PrintScreen", "Space", "Tab", "Enter", "Escape", "Insert", "Delete", "Home", "End", "PageUp", "PageDown", "Left", "Right", "Up", "Down", "Pause", "ScrollLock"];
    let f = (1..=24).map(|n| format!("F{n}"));
    // The layout gives the character without Shift.
    let c = char::from_u32(unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) } & 0x7fff).filter(|c| c.is_ascii_graphic() && *c != '+').map(String::from);
    names.iter().map(|n| n.to_string()).chain(f).chain(c).find(|n| parse_keys(n).is_ok_and(|k| k.1 == vk))
}
pub fn key_taken(keys: &str) -> bool {
    TAKEN.with_borrow(|t| t.iter().any(|k| k == keys))
}
/// Register a global hotkey.
pub fn bind(keys: &str, f: Rc<dyn Fn()>) -> Result<()> {
    let (m, k) = parse_keys(keys)?;
    KEYS.with_borrow_mut(|v| {
        let i = v.len() as i32 + 1;
        if unsafe { RegisterHotKey(Some(win::host()), i, m, k) }.is_err() {
            TAKEN.with_borrow_mut(|t| t.push(keys.into()));
            bail!("{keys}: {}", tr("another program uses this key"));
        }
        v.push(f);
        Ok(())
    })
}
/// Free all hotkeys.
pub fn unbind() {
    TAKEN.take();
    let n = KEYS.with_borrow_mut(|v| std::mem::take(v).len());
    for i in 0..n {
        unsafe {
            let _ = UnregisterHotKey(Some(win::host()), i as i32 + 1);
        }
    }
}
/// Read the settings and the script, and register the hotkeys again.
pub fn reload() -> Vec<String> {
    let mut bad = vec![];
    unbind();
    let cfg = Config::load().unwrap_or_else(|e| {
        bad.push(format!("{e:#}"));
        Config::default()
    });
    i18n::set(&cfg.language);
    ui::set_app_theme(cfg.theme);
    gfx::set_ui_font(&cfg.ui_font);
    let h = &cfg.hotkeys;
    for (k, c) in [
        (&h.editor, "edit"),
        (&h.open, "open"),
        (&h.region, "open region"),
        (&h.window, "quick window --editor"),
        (&h.fullscreen, "edit fullscreen"),
        (&h.record, "record-toggle"),
        (&h.record_gif, "record-toggle --gif"),
        (&h.ocr, "ocr"),
        (&h.scroll, "scroll"),
        (&h.edit_clipboard, "clipboard"),
    ] {
        if !k.is_empty() {
            if let Err(e) = bind(k, Rc::new(move || run_line(c))) {
                bad.push(format!("{e:#}"));
            }
        }
    }
    if let Err(e) = script::load() {
        bad.push(format!("{e:#}"));
    }
    bad.iter().for_each(|b| log(b));
    bad
}
fn reload_and_tell() {
    let bad = reload();
    if bad.is_empty() {
        output::toast("HyprCapture", &tr("Settings loaded"), None);
    } else {
        output::toast(&tr("Some settings do not work"), &bad.join("\n"), None);
    }
}
/// Run a command from a hotkey or a script.
pub fn run_line(c: &str) {
    let args: Vec<String> = std::iter::once(String::new()).chain(c.split_whitespace().map(String::from)).collect();
    if let Err(e) = command(&args, None) {
        log(&format!("{c}: {e:#}"));
        output::toast("HyprCapture", &format!("{e:#}"), None);
    }
}
#[derive(Debug)]
struct Usage(String);
impl std::fmt::Display for Usage {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Usage {}

/// `args[0]` is the caller's folder. Runs on the UI thread.
fn command(args: &[String], reply: Option<output::Reply>) -> Result<()> {
    let cwd = Path::new(&args[0]);
    let mut it = args[1..].iter().map(|s| s.as_str());
    let verb = it.next().unwrap_or("");
    let mut r = overlay::Request { reply, ..Default::default() };
    let mut file = None;
    let need = |v: Option<&str>, n: &str| v.map(String::from).ok_or_else(|| Usage(format!("{n} needs a value")));
    while let Some(a) = it.next() {
        match a {
            "--save" => r.save = Some(true),
            "--no-save" => r.save = Some(false),
            "--copy" => r.copy = Some(true),
            "--no-copy" => r.copy = Some(false),
            "--editor" => r.edit = true,
            "--gif" => r.format = Some(config::Format::Gif),
            "--timeout" => drop(need(it.next(), a)?),
            "-o" => r.path = Some(need(it.next(), a)?).filter(|p| p != "-").map(|p| cwd.join(p)),
            a if a.starts_with('-') => return Err(Usage(format!("unknown option {a}")).into()),
            a => match Mode::parse(a) {
                Some(m) if verb != "image" => r.mode = Some(m),
                _ => file = Some(cwd.join(a)),
            },
        }
    }
    if let (Some(f), true) = (&file, !matches!(verb, "image" | "explorer")) {
        return Err(Usage(format!("unknown mode {}", f.file_name().unwrap_or_default().to_string_lossy())).into());
    }
    match verb {
        "open" | "edit" | "shot" | "record" | "scroll" | "ocr" => {
            if overlay::is_open() {
                bail!("a capture is already open");
            }
            r.edit |= verb == "edit";
            r.record = verb == "record";
            if r.record && record::active() {
                bail!("a recording is active");
            }
            if verb == "shot" && r.path.is_none() {
                r.path = Some(std::env::temp_dir().join(format!("hyprcapture-shot-{}.png", unsafe { windows::Win32::System::SystemInformation::GetTickCount64() })));
            }
            r.scroll = verb == "scroll";
            if verb == "ocr" {
                r.pick = Some(Box::new(|i| i.into_iter().for_each(ocr::copy_text)));
            }
            if verb == "edit" && r.mode == Some(Mode::Fullscreen) {
                // Nothing to select, so go straight to the editor.
                let (all, p) = (capture::monitors(), capture::cursor_pos());
                r.area = all.iter().find(|m| m.rect.has(p.0, p.1)).or(all.first()).map(|m| m.rect);
            }
            overlay::open(r);
        }
        "quick" => overlay::quick(r),
        "image" => match file {
            Some(f) => editwin::open_file(f),
            None => return Err(Usage("image needs a file".into()).into()),
        },
        "clipboard" => editwin::open_clipboard(),
        "record-toggle" if record::active() => record::stop(),
        "record-toggle" => {
            r.record = true;
            overlay::open(r)
        }
        "record-stop" => record::stop(),
        "cancel" => overlay::cancel(),
        "settings" => settings::open(),
        "explorer" => match args.get(2).map(String::as_str) {
            Some("on") => explorer::set(true)?,
            Some("off") => explorer::set(false)?,
            _ => return Err(Usage("explorer needs on or off".into()).into()),
        },
        "reload" => reload_and_tell(),
        "quit" => quit(),
        v => return Err(Usage(format!("unknown command {v}")).into()),
    }
    Ok(())
}
fn quit() {
    // A recording must finish its file first.
    record::stop_and_wait();
    unsafe {
        let _ = Shell_NotifyIconW(NIM_DELETE, &tray(0));
        PostQuitMessage(0);
    }
}
/// One client of the pipe, on its own thread.
fn client(ui: win::Remote, args: Vec<String>, mut f: std::fs::File) {
    let mut say = |code: i32, out: &str| {
        writeln!(f, "{}", serde_json::json!({ "code": code, "out": out })).and_then(|_| f.sync_all()).is_ok()
    };
    let verb = args.get(1).map_or("", |s| s.as_str());
    if verb == "state" {
        let follow = args.iter().any(|a| a == "--follow");
        let mut last = String::new();
        loop {
            let s = record::state();
            // The clock runs on; send a line for a change of phase or each second.
            if s != last && !say(0, &s) || !follow {
                return;
            }
            last = s;
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    let shot = verb == "shot";
    let wait = args.windows(2).find(|w| w[0] == "--timeout").map(|w| w[1].parse::<f64>());
    let wait = match wait {
        Some(Ok(s)) if s > 0.0 && s < 1e6 => Duration::from_secs_f64(s),
        None => Duration::from_secs(1 << 30),
        _ => {
                say(64, "--timeout needs a positive number of seconds");
                return;
            }
    };
    let (tx, rx) = mpsc::channel();
    let (done, ran) = mpsc::channel();
    ui.run(move || {
        let _ = done.send(command(&args, shot.then_some(tx)).map_err(|e| (if e.is::<Usage>() { 64 } else { 2 }, format!("{e:#}"))));
    });
    match ran.recv() {
        Ok(Err((c, e))) => {
                say(c, &e);
                return;
            }
        Ok(Ok(())) if shot => {}

        Ok(Ok(())) => {
                say(0, "");
                return;
            }
        Err(_) => {
                say(2, "the program stopped");
                return;
            }
    }
    match rx.recv_timeout(wait) {
        Ok(Ok(p)) => say(0, &p.to_string_lossy()),
        Ok(Err(e)) => say(2, &e),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            ui.run(overlay::cancel);
            say(2, "timeout")
        }
        Err(_) => say(1, ""),
    };
}

fn tray(flags: u32) -> NOTIFYICONDATAW {
    let mut n = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: win::host(), uID: 1, uFlags: NOTIFY_ICON_DATA_FLAGS(flags), uCallbackMessage: WM_TRAY, ..Default::default() };
    unsafe {
        if let Ok(i) = GetModuleHandleW(None) {
            n.hIcon = LoadImageW(Some(i.into()), PCWSTR(tray_icon() as usize as _), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_SHARED).map(|h| HICON(h.0)).unwrap_or_default();
        }
    }
    n
}
/// The taskbar has its own light and dark setting.
fn tray_icon() -> u16 {
    10 + ui::theme_light(w!("SystemUsesLightTheme")) as u16 + if record::active() { 2 } else { 0 }
}
/// Show the tray icon with this hint.
pub fn set_tray(tip: &str) {
    let mut n = tray((NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP).0);
    for (d, s) in n.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
        *d = s;
    }
    unsafe {
        if !Shell_NotifyIconW(NIM_MODIFY, &n).as_bool() {
            let _ = Shell_NotifyIconW(NIM_ADD, &n);
            n.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &n);
        }
    }
}
fn schtasks(args: &[&str]) -> std::io::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("schtasks.exe").args(args).creation_flags(CREATE_NO_WINDOW).output()
}
fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&apos;")
}
pub fn starts_with_windows() -> bool {
    if schtasks(&["/Query", "/TN", STARTUP_TASK]).is_ok_and(|o| o.status.success()) {
        return true;
    }
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, w!("HyprCapture"), RRF_RT_REG_SZ, None, None, None).is_ok() }
}
pub fn set_start(on: bool) {
    // Always clear the legacy HKCU\Run entry so Explorer does not queue a slow duplicate launch.
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, w!("HyprCapture"));
    }
    if !on {
        let _ = schtasks(&["/Delete", "/TN", STARTUP_TASK, "/F"]);
        return;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let launcher = exe.with_file_name("hyprcapture-launcher.exe");
    let (cmd, args_xml) = if launcher.is_file() {
        (launcher, String::new())
    } else {
        (exe.clone(), "\n      <Arguments>--background</Arguments>".into())
    };
    let dir = cmd.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(d), Ok(u)) if !d.is_empty() && !u.is_empty() => format!("{d}\\{u}"),
        (_, Ok(u)) if !u.is_empty() => u,
        _ => {
            log("start with Windows: missing USERNAME");
            return;
        }
    };
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <RegistrationInfo>\r\n\
    <Author>HyprCapture</Author>\r\n\
    <Description>Starts HyprCapture immediately when you sign in to Windows.</Description>\r\n\
  </RegistrationInfo>\r\n\
  <Principals>\r\n\
    <Principal id=\"Author\">\r\n\
      <UserId>{user}</UserId>\r\n\
      <LogonType>InteractiveToken</LogonType>\r\n\
    </Principal>\r\n\
  </Principals>\r\n\
  <Settings>\r\n\
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n\
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n\
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n\
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n\
    <Priority>4</Priority>\r\n\
  </Settings>\r\n\
  <Triggers>\r\n\
    <LogonTrigger>\r\n\
      <UserId>{user}</UserId>\r\n\
    </LogonTrigger>\r\n\
  </Triggers>\r\n\
  <Actions Context=\"Author\">\r\n\
    <Exec>\r\n\
      <Command>{cmd}</Command>{args_xml}\r\n\
      <WorkingDirectory>{dir}</WorkingDirectory>\r\n\
    </Exec>\r\n\
  </Actions>\r\n\
</Task>\r\n",
        user = xml_escape(&user),
        cmd = xml_escape(&cmd.to_string_lossy()),
        args_xml = args_xml,
        dir = xml_escape(&dir),
    );
    let tmp = std::env::temp_dir().join(format!("hyprcapture-task-{}.xml", std::process::id()));
    let mut bytes = Vec::with_capacity(2 + xml.len() * 2);
    bytes.extend_from_slice(&[0xFF, 0xFE]);
    for u in xml.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    if let Err(e) = std::fs::write(&tmp, bytes) {
        log(&format!("start with Windows: write xml: {e}"));
        return;
    }
    let tmp_s = tmp.to_string_lossy().into_owned();
    match schtasks(&["/Create", "/TN", STARTUP_TASK, "/XML", &tmp_s, "/F"]) {
        Ok(o) if o.status.success() => {}
        Ok(o) => log(&format!("start with Windows: schtasks failed: {}", String::from_utf8_lossy(&o.stderr).trim())),
        Err(e) => log(&format!("start with Windows: schtasks error: {e}")),
    }
    let _ = std::fs::remove_file(&tmp);
}
fn tray_menu(at: (i32, i32)) {
    use menu::{item, line};
    let cfg = Config::load().unwrap_or_default();
    let h = cfg.hotkeys.clone();
    let go = |c: &'static str| move || run_line(c);
    let shots = config::expand(&cfg.save_dir);
    let mut v = vec![];
    if record::active() {
        v.extend([item("stop", "Stop recording", &h.record, record::stop), line()]);
    }
    v.extend([
        item("select_all", "Capture and edit", &h.editor, go("edit")),
        item("select_window", "Window", &h.window, go("quick window --editor")),
        item("screenshot_monitor", "Fullscreen", &h.fullscreen, go("edit fullscreen")),
        item("radio_button_checked", "Record", &h.record, go("record")).when(!record::active()),
        item("radio_button_checked", "Record GIF", &h.record_gif, go("record --gif")).when(!record::active()),
        item("document_scanner", "Copy text from screen", &h.ocr, go("ocr")),
        item("fit_screen", "Scrolling capture", &h.scroll, go("scroll")),
        line(),
        item("image", "Open an image", "", editwin::open_dialog),
        item("content_paste", "Edit the clipboard", &h.edit_clipboard, go("clipboard")),
        item("folder_open", "Open the screenshot folder", "", move || {
            let _ = std::fs::create_dir_all(&shots);
            output::open_path(&shots);
        }),
        line(),
        item("tune", "Settings", "", settings::open),
        item("restart_alt", "Reload", "", reload_and_tell),
        line(),
        item("close", "Quit", "", quit),
    ]);
    menu::open(at, v);
}
extern "system" fn host(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        win::WM_JOBS => win::run_jobs(),
        win::WM_REMOTE => win::run_remote(wp),
        WM_HOTKEY => {
            // Clone first: a hotkey can reload the list.
            if let Some(f) = KEYS.with_borrow(|k| k.get(wp.0.wrapping_sub(1)).cloned()) {
                f();
            }
        }
        WM_TRAY => {
            let at = ((wp.0 & 0xffff) as i16 as i32, ((wp.0 >> 16) & 0xffff) as i16 as i32);
            match (lp.0 & 0xffff) as u32 {
                WM_CONTEXTMENU => tray_menu(at),
                // Left click and Enter.
                NIN_SELECT => run_line(if record::active() { "record-stop" } else { "edit" }),
                _ => {}
            }
        }
        m if m != 0 && m == TASKBAR.get() => set_tray("HyprCapture"),
        WM_SETTINGCHANGE => unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &tray(NIF_ICON.0));
        },
        WM_QUERYENDSESSION => {
            record::stop_and_wait();
            return LRESULT(1);
        }
        _ => return unsafe { DefWindowProcW(h, m, wp, lp) },
    }
    LRESULT(0)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quiet = args.iter().any(|a| a == "--background");
    std::panic::set_hook(Box::new(|p| log(&format!("panic: {p}"))));
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // The second start asks the first one to work.
        if let Ok(mut c) = pipe::Client::open() {
            if !quiet {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let file = args.first().filter(|a| Path::new(a).is_file()).map(|a| std::path::absolute(a).unwrap_or(PathBuf::from(a)));
                let line = match file {
                    Some(f) => vec![String::new(), "image".into(), f.to_string_lossy().into()],
                    None => vec![String::new(), "edit".into()],
                };
                c.send(&serde_json::to_string(&line)?)?;
                c.line();
            }
            return Ok(());
        }
        OleInitialize(None)?;
        let inst: HINSTANCE = GetModuleHandleW(None)?.into();
        let wc = WNDCLASSW { lpfnWndProc: Some(host), hInstance: inst, lpszClassName: w!("HyprCaptureHost"), ..Default::default() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(WS_EX_TOOLWINDOW, w!("HyprCaptureHost"), w!("HyprCapture"), WS_POPUP, 0, 0, 0, 0, None, None, Some(inst), None)?;
        win::set_host(h);
        let tb = RegisterWindowMessageW(w!("TaskbarCreated"));
        TASKBAR.set(tb);
        // Allow TaskbarCreated and theme broadcasts from Medium-IL Explorer when running with UIAccess.
        if tb != 0 {
            let _ = ChangeWindowMessageFilterEx(h, tb, MSGFLT_ALLOW, None);
        }
        let _ = ChangeWindowMessageFilterEx(h, WM_SETTINGCHANGE, MSGFLT_ALLOW, None);
    }
    if let Err(e) = output::register_app() {
        log(&format!("notifications: {e:#}"));
    }
    let bad = reload();
    set_tray("HyprCapture");
    let ui = win::Remote::new();
    pipe::serve(move |a, f| client(ui, a, f));
    // Make the graphics device now, so that the first hotkey is fast.
    win::defer(|| drop(gfx::gpu()));
    if !bad.is_empty() {
        output::toast(&tr("Some settings do not work"), &bad.join("\n"), None);
    } else if !quiet && args.is_empty() {
        let k = Config::load().unwrap_or_default().hotkeys.editor;
        output::toast(&tr("HyprCapture is ready"), &format!("{} {k}", tr("Capture:")), None);
    }
    if let Some(f) = args.first().filter(|a| Path::new(a).is_file()) {
        editwin::open_file(f.into());
    }
    let mut m = MSG::default();
    unsafe {
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    Ok(())
}
