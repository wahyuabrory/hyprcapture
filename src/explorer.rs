//! "Edit with HyprCapture" and "Open with" in File Explorer, for this user only.
use crate::i18n::tr;
use crate::win::wide;
use anyhow::{Context, Result};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::{SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify};
use windows::core::{HSTRING, PCWSTR};

const TYPES: [&str; 18] = ["png", "jpg", "jpeg", "bmp", "gif", "tif", "tiff", "webp", "heic", "heif", "avif", "ico", "jxl", "apng", "mp4", "webm", "mov", "mkv"];
const CLASSES: &str = "Software\\Classes";
const FILE: &str = "HyprCapture.File";
const PROGRAM: &str = "Applications\\hyprcapture.exe";

fn verb(ext: &str) -> String {
    format!("SystemFileAssociations\\.{ext}\\shell\\HyprCapture")
}
fn write(key: &str, name: &str, value: &str) -> Result<()> {
    let v = wide(value);
    let n = HSTRING::from(name);
    let n = if name.is_empty() { PCWSTR::null() } else { PCWSTR(n.as_ptr()) };
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(format!("{CLASSES}\\{key}")), n, REG_SZ.0, Some(v.as_ptr().cast()), (v.len() * 2) as u32).ok().with_context(|| format!("Cannot write {key}")) }
}
pub fn active() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &HSTRING::from(format!("{CLASSES}\\{FILE}\\shell\\open\\command")), None, RRF_RT_REG_SZ, None, None, None).is_ok() }
}
pub fn set(on: bool) -> Result<()> {
    if on {
        let exe = std::env::current_exe()?.display().to_string();
        let (run, icon) = (format!("\"{exe}\" \"%1\""), format!("\"{exe}\",0"));
        write(PROGRAM, "FriendlyAppName", "HyprCapture")?;
        for k in [PROGRAM, FILE] {
            write(&format!("{k}\\DefaultIcon"), "", &icon)?;
            write(&format!("{k}\\shell\\open\\command"), "", &run)?;
        }
        for e in TYPES {
            write(&format!("{PROGRAM}\\SupportedTypes"), &format!(".{e}"), "")?;
            // Windows adds the program to "Open with"; the default program does not change.
            write(&format!(".{e}\\OpenWithProgids"), FILE, "")?;
            write(&verb(e), "", &tr("Edit with HyprCapture"))?;
            write(&verb(e), "Icon", &icon)?;
            write(&format!("{}\\command", verb(e)), "", &run)?;
        }
    } else {
        let mut keys = vec![PROGRAM.to_string(), FILE.to_string()];
        keys.extend(TYPES.iter().map(|e| verb(e)));
        unsafe {
            // A missing key is fine.
            for k in keys {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(format!("{CLASSES}\\{k}")));
            }
            for e in TYPES {
                let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(format!("{CLASSES}\\.{e}\\OpenWithProgids")), &HSTRING::from(FILE));
            }
        }
    }
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
    Ok(())
}
