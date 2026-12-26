//! Command line for HyprCapture. It sends one command to the tray program and prints the answer.
#[path = "../pipe.rs"]
mod pipe;
use std::io::{IsTerminal, Write};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_HIDE;
use windows::core::{HSTRING, w};

const HELP: &str = "\
hcap: control HyprCapture

  hcap open [region|window|fullscreen]    select and capture
  hcap edit [region|window|fullscreen]    select and edit in place
  hcap quick [region|window|fullscreen]   capture without the overlay
      --save | --no-save, --copy | --no-copy   override the settings
  hcap shot [mode] [-o PATH|-] [--editor] [--timeout SEC]
      one capture for a script; writes PNG bytes to stdout, or to PATH
  hcap image FILE                         open a picture in the editor
  hcap clipboard                          edit the clipboard picture
  hcap record [mode]                      select and record
  hcap record-toggle [--gif] | record-stop
  hcap scroll                             select an area and capture it while it scrolls
  hcap ocr                                select an area and copy its text
  hcap state [--follow]                   recording state as JSON
  hcap settings                           open the settings
  hcap explorer on | off                  edit files from the right-click menu
  hcap cancel | reload | quit

Exit codes: 0 done, 1 cancelled, 2 error, 64 usage.";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(match args.first().map(|s| s.as_str()) {
        None | Some("-h" | "--help" | "help") => {
            println!("{HELP}");
            0
        }
        _ => run(args),
    });
}
fn run(args: Vec<String>) -> i32 {
    let to_stdout = args[0] == "shot" && args.windows(2).find(|w| w[0] == "-o").is_none_or(|w| w[1] == "-");
    if to_stdout && std::io::stdout().is_terminal() {
        eprintln!("hcap: shot writes PNG bytes; use -o PATH, or send stdout to a file or a program");
        return 64;
    }
    let cwd = std::env::current_dir().unwrap_or_default().to_string_lossy().to_string();
    let mut line = vec![cwd];
    line.extend(args.iter().cloned());
    let mut p = match connect(&args[0]) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("hcap: {e}");
            return 2;
        }
    };
    if let Err(e) = p.send(&serde_json::to_string(&line).unwrap()) {
        eprintln!("hcap: {e}");
        return 2;
    }
    let mut code = 2;
    while let Some(l) = p.line() {
        let v: serde_json::Value = serde_json::from_str(&l).unwrap_or_default();
        code = v["code"].as_i64().unwrap_or(2) as i32;
        let out = v["out"].as_str().unwrap_or("");
        if out.is_empty() {
            continue;
        }
        if code != 0 {
            eprintln!("hcap: {out}");
        } else if to_stdout {
            let r = std::fs::read(out).and_then(|b| std::io::stdout().write_all(&b));
            let _ = std::fs::remove_file(out);
            if let Err(e) = r {
                eprintln!("hcap: {e}");
                return 2;
            }
        } else {
            println!("{out}");
        }
    }
    code
}
/// Start the tray program when it does not run yet.
fn connect(verb: &str) -> std::io::Result<pipe::Client> {
    match pipe::Client::open() {
        Ok(p) => return Ok(p),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound || matches!(verb, "quit" | "cancel" | "record-stop") => return Err(e),
        Err(_) => {}
    }
    let exe = std::env::current_exe()?.with_file_name("hyprcapture.exe");
    // ShellExecute routes through Appinfo so a uiAccess="true" binary launches without error 740.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let r = ShellExecuteW(None, w!("open"), &HSTRING::from(exe.as_path()), w!("--background"), None, SW_HIDE);
        if r.0 as isize <= 32 {
            return Err(std::io::Error::last_os_error());
        }
    }
    let end = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        std::thread::sleep(std::time::Duration::from_millis(50));
        match pipe::Client::open() {
            Ok(p) => return Ok(p),
            Err(e) if std::time::Instant::now() > end => return Err(e),
            Err(_) => {}
        }
    }
}
