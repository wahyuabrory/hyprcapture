//! Named pipe between `hcap` and the tray program. One text line per message.
#![allow(dead_code)]
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Result, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::FromRawHandle;
use windows::Win32::Foundation::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Pipes::*;
use windows::core::HSTRING;

fn name() -> String {
    // The session number keeps two signed-in users apart.
    let mut s = 0;
    unsafe {
        let _ = windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut s);
    }
    format!(r"\\.\pipe\hyprcapture-{s}")
}
pub struct Client(BufReader<File>);
impl Client {
    pub fn open() -> Result<Client> {
        let n = name();
        loop {
            // Identification level: a false server cannot act as this user.
            match OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION.0).open(&n) {
                Ok(f) => return Ok(Client(BufReader::new(f))),
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => unsafe {
                    let _ = WaitNamedPipeW(&HSTRING::from(&n), 2000);
                },
                Err(e) => return Err(e),
            }
        }
    }
    pub fn send(&mut self, s: &str) -> Result<()> {
        writeln!(self.0.get_mut(), "{s}")
    }
    pub fn line(&mut self) -> Option<String> {
        let mut s = String::new();
        (self.0.read_line(&mut s).ok()? > 0).then(|| s.trim_end().to_string())
    }
}
/// Accept commands for the life of the program. `f` runs on a thread for each client.
pub fn serve(f: impl Fn(Vec<String>, File) + Send + Sync + Clone + 'static) {
    std::thread::spawn(move || {
        let mut first = FILE_FLAG_FIRST_PIPE_INSTANCE;
        loop {
            let h = unsafe { CreateNamedPipeW(&HSTRING::from(name()), PIPE_ACCESS_DUPLEX | first, PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, 4096, 65536, 0, None) };
            if h.is_invalid() {
                eprintln!("pipe: {}", std::io::Error::last_os_error());
                return;
            }
            first = FILE_FLAGS_AND_ATTRIBUTES(0);
            unsafe {
                let r = ConnectNamedPipe(h, None);
                if r.is_err_and(|e| e.code() != ERROR_PIPE_CONNECTED.to_hresult()) {
                    let _ = CloseHandle(h);
                    continue;
                }
            }
            let f = f.clone();
            let raw = h.0 as isize;
            std::thread::spawn(move || {
                let mut file = unsafe { File::from_raw_handle(raw as *mut _) };
                let mut s = String::new();
                if BufReader::new(&mut file).read_line(&mut s).is_ok() {
                    if let Ok(a) = serde_json::from_str::<Vec<String>>(&s) {
                        f(a, file);
                    }
                }
            });
        }
    });
}
