//! Named pipe between `hcap` and the tray program. One text line per message.
#![allow(dead_code)]
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Result, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::FromRawHandle;
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::*;
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Pipes::*;
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{HSTRING, PWSTR};

fn name() -> String {
    // The session number keeps two signed-in users apart.
    let mut s = 0;
    unsafe {
        let _ = windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut s);
    }
    format!(r"\\.\pipe\hyprcapture-{s}")
}

struct PipeSd(PSECURITY_DESCRIPTOR);
impl Drop for PipeSd {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0.0)));
            }
        }
    }
}

/// Allow the current user at Medium integrity (and SYSTEM/Admins) to connect when the server runs with UIAccess or elevated.
fn pipe_security() -> Option<(PipeSd, SECURITY_ATTRIBUTES)> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
        let mut buf = vec![0u8; needed as usize];
        let ok = needed > 0 && GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), needed, &mut needed).is_ok();
        let _ = CloseHandle(token);
        if !ok {
            return None;
        }
        let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let mut sid_ptr = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid_ptr).ok()?;
        let sid = sid_ptr.to_string().ok();
        let _ = LocalFree(Some(HLOCAL(sid_ptr.0.cast())));
        let sid = sid?;
        let sddl = format!("D:(A;;GRGW;;;{sid})(A;;GA;;;SY)(A;;GA;;;BA)S:(ML;;NW;;;ME)");
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(sddl), SDDL_REVISION_1, &mut sd, None).ok()?;
        let sa = SECURITY_ATTRIBUTES { nLength: size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: sd.0, bInheritHandle: false.into() };
        Some((PipeSd(sd), sa))
    }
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
        let sec = pipe_security();
        loop {
            let sa = sec.as_ref().map(|(_, sa)| sa as *const SECURITY_ATTRIBUTES);
            let h = unsafe { CreateNamedPipeW(&HSTRING::from(name()), PIPE_ACCESS_DUPLEX | first, PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS, PIPE_UNLIMITED_INSTANCES, 4096, 65536, 0, sa) };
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
