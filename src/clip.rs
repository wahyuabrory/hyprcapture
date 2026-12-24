//! Clipboard: images, files, text, and a snapshot that Delete can restore.
use crate::img::Image;
use crate::win::host;
use anyhow::{Result, bail};
use std::path::Path;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::*;
use windows::Win32::UI::Shell::*;
use windows::core::{BOOL, HSTRING, w};

struct Open;
impl Open {
    fn new() -> Result<Open> {
        for i in 0..10 {
            unsafe {
                if OpenClipboard(Some(host())).is_ok() {
                    return Ok(Open);
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10 + i * 5));
        }
        bail!("Another program holds the clipboard")
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}
fn put(format: u32, bytes: &[u8]) -> Result<()> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1))?;
        let p = GlobalLock(h);
        if p.is_null() {
            bail!("no clipboard memory");
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.cast(), bytes.len());
        let _ = GlobalUnlock(h);
        if let Err(e) = SetClipboardData(format, Some(HANDLE(h.0))) {
            let _ = GlobalFree(Some(h));
            return Err(e.into());
        }
        Ok(())
    }
}
fn get(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let h = HGLOBAL(GetClipboardData(format).ok()?.0);
        let p = GlobalLock(h);
        if p.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(p.cast::<u8>(), GlobalSize(h)).to_vec();
        let _ = GlobalUnlock(h);
        Some(v)
    }
}
fn png_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("PNG")) }
}
fn hdrop(paths: &[&Path]) -> Vec<u8> {
    let head = DROPFILES { pFiles: size_of::<DROPFILES>() as u32, fWide: BOOL(1), ..Default::default() };
    let mut v = unsafe { std::slice::from_raw_parts((&head as *const DROPFILES).cast::<u8>(), size_of::<DROPFILES>()) }.to_vec();
    for p in paths {
        v.extend(HSTRING::from(*p).iter().chain(&[0]).flat_map(|u| u.to_le_bytes()));
    }
    v.extend([0, 0]);
    v
}
/// PNG keeps transparency, DIBV5 suits older programs, and the file entry lets Explorer paste it.
pub fn set_image(img: &Image, file: Option<&Path>) -> Result<()> {
    let png = img.png()?;
    let h = BITMAPV5HEADER {
        bV5Size: size_of::<BITMAPV5HEADER>() as u32,
        bV5Width: img.w,
        bV5Height: img.h,
        bV5Planes: 1,
        bV5BitCount: 32,
        bV5Compression: BI_BITFIELDS,
        bV5SizeImage: img.px.len() as u32,
        bV5RedMask: 0xff0000,
        bV5GreenMask: 0xff00,
        bV5BlueMask: 0xff,
        bV5AlphaMask: 0xff000000,
        bV5CSType: 0x73524742, // sRGB
        bV5Intent: 4,
        ..Default::default()
    };
    let mut dib = unsafe { std::slice::from_raw_parts((&h as *const BITMAPV5HEADER).cast::<u8>(), size_of::<BITMAPV5HEADER>()) }.to_vec();
    dib.reserve(img.px.len());
    for row in img.px.chunks_exact(img.stride()).rev() {
        dib.extend_from_slice(row);
    }
    let _o = Open::new()?;
    unsafe { EmptyClipboard()? };
    put(png_format(), &png)?;
    put(CF_DIBV5.0 as u32, &dib)?;
    if let Some(f) = file {
        put(CF_HDROP.0 as u32, &hdrop(&[f]))?;
    }
    Ok(())
}
pub fn set_file(p: &Path) -> Result<()> {
    let _o = Open::new()?;
    unsafe { EmptyClipboard()? };
    put(CF_HDROP.0 as u32, &hdrop(&[p]))
}
pub fn set_text(s: &str) -> Result<()> {
    let u: Vec<u8> = s.replace("\r\n", "\n").replace('\n', "\r\n").encode_utf16().chain(Some(0)).flat_map(|u| u.to_le_bytes()).collect();
    let _o = Open::new()?;
    unsafe { EmptyClipboard()? };
    put(CF_UNICODETEXT.0 as u32, &u)
}
pub fn text() -> Option<String> {
    let _o = Open::new().ok()?;
    let v = get(CF_UNICODETEXT.0 as u32)?;
    let u: Vec<u16> = v.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|c| *c != 0).collect();
    Some(String::from_utf16_lossy(&u))
}
pub fn files() -> Vec<std::path::PathBuf> {
    let Ok(_o) = Open::new() else { return vec![] };
    let Some(v) = get(CF_HDROP.0 as u32) else { return vec![] };
    let u: Vec<u16> = v.get(20..).unwrap_or(&[]).chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    u.split(|c| *c == 0).take_while(|s| !s.is_empty()).map(|s| String::from_utf16_lossy(s).into()).collect()
}
pub fn image() -> Option<Image> {
    let (png, dib) = {
        let _o = Open::new().ok()?;
        (get(png_format()), get(CF_DIB.0 as u32))
    };
    if let Some(i) = png.and_then(|p| Image::decode(&p).ok()) {
        return Some(i);
    }
    if let Some(d) = dib.filter(|d| d.len() > 40) {
        // A DIB is a BMP file without its 14-byte header.
        let u32_at = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
        let (size, bits, comp, used) = (u32_at(0), u16::from_le_bytes([d[14], d[15]]), u32_at(16), u32_at(32));
        let masks = if size == 40 && comp == 3 { 12 } else { 0 };
        let colors = if bits <= 8 { if used == 0 { 1 << bits } else { used } } else { 0 };
        let mut f = b"BM".to_vec();
        f.extend((14 + d.len() as u32).to_le_bytes());
        f.extend(0u32.to_le_bytes());
        f.extend((14 + size + masks + colors * 4).to_le_bytes());
        f.extend(&d);
        if let Ok(i) = Image::decode(&f) {
            return Some(i);
        }
    }
    files().first().and_then(|p| Image::load(p).ok())
}

#[derive(Clone, Default)]
pub struct Snapshot(Vec<(u32, Vec<u8>)>);
pub fn snapshot() -> Snapshot {
    let mut out = vec![];
    if let Ok(_o) = Open::new() {
        let mut f = 0;
        let mut total = 0;
        loop {
            f = unsafe { EnumClipboardFormats(f) };
            if f == 0 {
                break;
            }
            // GDI handles are not memory blocks. Windows makes them again from CF_DIB.
            let gdi = [CF_BITMAP, CF_PALETTE, CF_ENHMETAFILE, CF_METAFILEPICT].iter().any(|g| g.0 as u32 == f);
            if gdi || (0x80..=0x3ff).contains(&f) {
                continue;
            }
            if let Some(v) = get(f) {
                total += v.len();
                if total > 256 << 20 {
                    return Snapshot::default();
                }
                out.push((f, v));
            }
        }
    }
    Snapshot(out)
}
impl Snapshot {
    pub fn restore(&self) -> Result<()> {
        let _o = Open::new()?;
        unsafe { EmptyClipboard()? };
        for (f, v) in &self.0 {
            put(*f, v)?;
        }
        Ok(())
    }
}
