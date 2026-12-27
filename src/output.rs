//! Delivery: save, clipboard, notification, watermark, dialogs.
use crate::config::*;
use crate::doc::Doc;
use crate::gfx::*;
use crate::i18n::tr;
use crate::img::Image;
use crate::win::*;
use anyhow::{Context, Result, bail};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use windows::Data::Xml::Dom::XmlDocument;
use windows::UI::Notifications::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

/// What to do with a finished picture.
#[derive(Clone)]
pub struct Deliver {
    pub save: bool,
    pub copy: bool,
    pub thumb: bool,
    /// Save here instead of the screenshot folder.
    pub path: Option<PathBuf>,
    pub mode: Mode,
    pub meta: Meta,
    /// Where the picture was on screen, for the thumbnail's monitor.
    pub at: (i32, i32),
    /// SDR white when the picture keeps its HDR pixels.
    pub hdr: Option<f32>,
    /// The command line waits for the file.
    pub reply: Option<Reply>,
}
pub type Reply = std::sync::mpsc::Sender<Result<PathBuf, String>>;
/// Render and deliver on a worker thread. The last picture goes to the clipboard and the thumbnail.
pub fn deliver(docs: Vec<Doc>, d: Deliver, cfg: Config) {
    let ui = Remote::new();
    crate::gfx::work(move || {
        let n = docs.len();
        for (i, doc) in docs.into_iter().enumerate() {
            let mut d = d.clone();
            if i + 1 < n {
                d.copy = false;
                d.thumb = false;
            }
            match one(&doc, &d, &cfg) {
                Ok(done) => {
                    if let (Some(r), Some(p)) = (&d.reply, &done.path) {
                        let _ = r.send(Ok(p.clone()));
                    }
                    crate::script::after(ui, &done.path, d.mode, &d.meta);
                    if d.thumb && cfg.show_thumbnail {
                        let cfg = cfg.clone();
                        ui.run(move || crate::thumb::show(done, d.at, cfg));
                    }
                }
                Err(e) => {
                    crate::log(&format!("delivery failed: {e:#}"));
                    if let Some(r) = &d.reply {
                        let _ = r.send(Err(format!("{e:#}")));
                        continue;
                    }
                    toast(&tr("Could not save the image. Check the output directory and try again."), &format!("{e:#}"), None);
                }
            }
        }
    });
}
pub struct Done {
    pub img: Image,
    pub path: Option<PathBuf>,
    pub copied: bool,
    pub before: crate::clip::Snapshot,
}
fn one(doc: &Doc, d: &Deliver, cfg: &Config) -> Result<Done> {
    let img = watermark(doc.render(d.hdr)?, cfg, d.hdr)?;
    let mut path = None;
    if d.save || d.path.is_some() {
        let ext = if d.hdr.is_some() && img.hdr.is_some() { "heic".to_string() } else { Path::new(&cfg.filename_template).extension().map_or("png".into(), |e| e.to_string_lossy().to_lowercase()) };
        let ext = if ["png", "jpg", "jpeg", "bmp", "tif", "tiff", "heic", "pdf"].contains(&ext.as_str()) { ext } else { "png".into() };
        let p = d.path.clone().unwrap_or_else(|| output_path(&cfg.save_dir, &cfg.filename_template, &ext, &d.meta));
        write(&img, &p, d.hdr)?;
        if p.extension().is_some_and(|e| e == "heic") && cfg.hdr_save_sdr {
            img.sdr().save(&p.with_extension("png"))?;
        }
        path = Some(p);
    }
    let mut before = crate::clip::Snapshot::default();
    if d.copy {
        before = crate::clip::snapshot();
        crate::clip::set_image(&img.sdr(), path.as_deref().filter(|p| cfg.hdr_clipboard_format == HdrShare::Heic || p.extension().is_none_or(|e| e != "heic")))?;
    }
    if let Some(p) = path.as_deref().filter(|_| cfg.screenshot_notification) {
        toast(&notify_text(&cfg.notification_title_template, d.mode, &d.meta, p), &notify_text(&cfg.notification_body_template, d.mode, &d.meta, p), Some(p));
    }
    Ok(Done { img, path, copied: d.copy, before })
}
pub fn write(img: &Image, p: &Path, hdr: Option<f32>) -> Result<()> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).with_context(|| format!("Cannot make {}", d.display()))?;
    }
    match p.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
        Some("heic" | "heif") => crate::heic::save(img, p, hdr.unwrap_or(1.0)),
        Some("pdf") => {
            let cfg = Config::load().unwrap_or_default();
            write_pdf(img, p, cfg.ocr_mode != OcrMode::Off)
        }
        _ => img.sdr().save(p),
    }
}
pub fn write_pdf(img: &Image, p: &Path, with_ocr: bool) -> Result<()> {
    let page = if with_ocr {
        let cfg = Config::load().unwrap_or_default();
        match crate::ocr::recognise(img, &cfg) {
            Ok(p) => Some(p),
            Err(e) => {
                crate::log(&format!("pdf ocr skipped: {e:#}"));
                None
            }
        }
    } else {
        None
    };
    crate::pdf::save(img, p, page.as_ref())
}

// ---- watermark ----
fn length(s: &str, full: f32) -> f32 {
    let s = s.trim().trim_end_matches(',');
    match s.strip_suffix('%') {
        Some(p) => p.trim().parse::<f32>().unwrap_or(0.0) / 100.0 * full,
        None => s.trim_end_matches("px").trim().parse().unwrap_or(0.0),
    }
}
fn watermark(img: Image, cfg: &Config, hdr: Option<f32>) -> Result<Image> {
    let name = cfg.watermark.trim();
    if name.is_empty() {
        return Ok(img);
    }
    let (w, h) = (img.w as f32, img.h as f32);
    enum Mark {
        File(Image),
        Text(&'static [(&'static str, f32)], P, bool),
    }
    let mark = match name.to_lowercase().as_str() {
        "activate-linux" => Mark::Text(&[("Activate Linux", 24.0), ("Go to Settings to activate Linux.", 16.0)], (300.0, 68.0), false),
        "activate-windows" => Mark::Text(&[("Activate Windows", 24.0), ("Go to Settings to activate Windows.", 16.0)], (300.0, 68.0), false),
        "hypercam2" => Mark::Text(&[("Unregistered HyperCam 2", 30.0)], (400.0, 44.0), true),
        "hyprcam2" => Mark::Text(&[("Unregistered HyprCam 2", 30.0)], (400.0, 44.0), true),
        _ => Mark::File(Image::load(&expand(name)).context("watermark")?),
    };
    let (mw, mh) = match &mark {
        Mark::File(i) => (i.w as f32, i.h as f32),
        Mark::Text(_, s, _) => *s,
    };
    let tw = length(&cfg.watermark_width, w).max(1.0);
    let k = tw / mw;
    let th = mh * k;
    let pos = cfg.watermark_position.to_lowercase().replace(['_', ' '], "-");
    let has = |a: &[&str]| pos.split('-').any(|p| a.contains(&p));
    let x = if has(&["left"]) { 0.0 } else if has(&["right"]) { w - tw } else { (w - tw) / 2.0 };
    let y = if has(&["up", "top"]) { 0.0 } else if has(&["down", "bottom"]) { h - th } else { (h - th) / 2.0 };
    let off: Vec<&str> = cfg.watermark_offset.split([' ', ',']).filter(|s| !s.is_empty()).collect();
    let (x, y) = (x + off.first().map_or(0.0, |s| length(s, w)), y + off.get(1).map_or(0.0, |s| length(s, h)));
    let hdr = hdr.filter(|_| img.hdr.is_some());
    gpu().render(img.w, img.h, hdr, |c| {
        c.image(&img, RectF::new(0.0, 0.0, w, h), 1.0);
        match &mark {
            Mark::File(i) => c.image(i, RectF::new(x, y, tw, th), 1.0),
            Mark::Text(lines, size, boxed) => c.with(windows_numerics::Matrix3x2::scale(k, k) * windows_numerics::Matrix3x2::translation(x, y), || {
                if *boxed {
                    c.fill(RectF::new(0.0, 0.0, size.0, size.1), rgb(0xffffff));
                }
                let mut ty = 4.0;
                for (t, s) in *lines {
                    let f = Font { family: if *boxed { "Arial" } else { "Segoe UI" }.into(), size: *s, weight: 400, italic: false };
                    c.text(t, RectF::new(8.0, ty, size.0, s * 1.35), &f, if *boxed { rgb(0) } else { alpha(rgb(0xc4c4c4), 0.75) }, Align::Left);
                    ty += s * 1.4;
                }
            }),
        }
    })
}

// ---- notifications ----
const AUMID: PCWSTR = w!("HyprCapture");
/// Windows shows toasts only for a registered application id.
pub fn register_app() -> Result<()> {
    unsafe {
        SetCurrentProcessExplicitAppUserModelID(AUMID)?;
        let icon = dir().join("icon.png");
        if !icon.exists() {
            std::fs::create_dir_all(dir())?;
            std::fs::write(&icon, include_bytes!("../assets/icon.png"))?;
        }
        let mut k = HKEY::default();
        RegCreateKeyW(HKEY_CURRENT_USER, w!("Software\\Classes\\AppUserModelId\\HyprCapture"), &mut k).ok()?;
        for (n, v) in [(w!("DisplayName"), "HyprCapture".to_string()), (w!("IconUri"), icon.to_string_lossy().to_string())] {
            let v: Vec<u8> = wide(&v).iter().flat_map(|u| u.to_le_bytes()).collect();
            RegSetValueExW(k, n, None, REG_SZ, Some(&v)).ok()?;
        }
        let _ = RegCloseKey(k);
    }
    Ok(())
}
pub fn toast(title: &str, body: &str, img: Option<&Path>) {
    let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let pic = img.filter(|p| p.extension().is_some_and(|e| e == "png" || e == "jpg")).map_or(String::new(), |p| format!("<image placement=\"hero\" src=\"{}\"/>", esc(&p.to_string_lossy())));
    let launch = img.map_or(String::new(), |p| format!(" activationType=\"protocol\" launch=\"file:///{}\"", esc(&p.to_string_lossy().replace('\\', "/").replace(' ', "%20").replace('#', "%23"))));
    let x = format!("<toast{launch}><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text>{pic}</binding></visual><audio silent=\"true\"/></toast>", esc(title), esc(body));
    let r = (|| {
        let d = XmlDocument::new()?;
        d.LoadXml(&HSTRING::from(x))?;
        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from("HyprCapture"))?.Show(&ToastNotification::CreateToastNotification(&d)?)
    })();
    if let Err(e) = r {
        crate::log(&format!("notification failed: {e}"));
    }
}

// ---- shell ----
pub fn open_path(p: &Path) {
    verb(p, w!("open"));
}
fn verb(p: &Path, v: PCWSTR) {
    unsafe {
        let r = ShellExecuteW(None, v, &HSTRING::from(p), None, None, SW_SHOWNORMAL);
        if r.0 as isize <= 32 {
            crate::log(&format!("Windows cannot open {}", p.display()));
        }
    }
}
pub fn open_with(p: &Path) {
    let name = HSTRING::from(p);
    let i = OPENASINFO { pcszFile: PCWSTR(name.as_ptr()), pcszClass: PCWSTR::null(), oaifInFlags: OAIF_EXEC | OAIF_HIDE_REGISTRATION };
    unsafe {
        let _ = SHOpenWithDialog(None, &i);
    }
}
pub fn show_in_folder(p: &Path) {
    unsafe {
        let id = ILCreateFromPathW(&HSTRING::from(p));
        if !id.is_null() {
            let _ = SHOpenFolderAndSelectItems(id, None, 0);
            ILFree(Some(id));
        }
    }
}
/// Send a file to the Recycle Bin.
pub fn recycle(p: &Path) -> Result<()> {
    unsafe {
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI)?;
        let i: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(p), None)?;
        op.DeleteItem(&i, None)?;
        op.PerformOperations()?;
        if op.GetAnyOperationsAborted()?.as_bool() {
            bail!("Windows did not delete {}", p.display());
        }
    }
    Ok(())
}
pub fn print(img: &Image) -> Result<()> {
    let p = std::env::temp_dir().join("hyprcapture-print.png");
    img.sdr().save(&p)?;
    verb(&p, w!("print"));
    Ok(())
}
const PICTURES: PCWSTR = w!("*.png;*.jpg;*.jpeg;*.bmp;*.gif;*.tif;*.tiff;*.webp;*.heic;*.heif;*.avif;*.ico;*.jxl");
pub fn open_url(url: &str) {
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL);
    }
}
pub fn ask_file_filter(owner: HWND, name: &str, spec: &str) -> Option<PathBuf> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let n = HSTRING::from(name);
        let s = HSTRING::from(spec);
        let f = [COMDLG_FILTERSPEC { pszName: PCWSTR(n.as_ptr()), pszSpec: PCWSTR(s.as_ptr()) }];
        d.SetFileTypes(&f).ok()?;
        d.Show(Some(owner)).ok()?;
        path_of(&d.GetResult().ok()?)
    }
}
pub fn ask_save_filter(owner: HWND, default_name: &str, ext: &str, label: &str, spec: &str) -> Option<PathBuf> {
    unsafe {
        let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL).ok()?;
        let n = HSTRING::from(label);
        let s = HSTRING::from(spec);
        let f = [COMDLG_FILTERSPEC { pszName: PCWSTR(n.as_ptr()), pszSpec: PCWSTR(s.as_ptr()) }];
        d.SetFileTypes(&f).ok()?;
        d.SetDefaultExtension(&HSTRING::from(ext)).ok()?;
        d.SetFileName(&HSTRING::from(default_name)).ok()?;
        d.Show(Some(owner)).ok()?;
        path_of(&d.GetResult().ok()?)
    }
}
pub fn ask_folder(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        d.SetOptions(d.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        d.Show(Some(owner)).ok()?;
        let p = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast()));
        s.map(PathBuf::from)
    }
}
pub fn ask_open(owner: HWND) -> Option<PathBuf> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_ALL).ok()?;
        let name = HSTRING::from(tr("Images"));
        d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PICTURES }]).ok()?;
        d.Show(Some(owner)).ok()?;
        path_of(&d.GetResult().ok()?)
    }
}
fn path_of(i: &IShellItem) -> Option<PathBuf> {
    unsafe {
        let p = i.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok()?;
        CoTaskMemFree(Some(p.0.cast()));
        Some(s.into())
    }
}
pub struct SavePick {
    pub path: PathBuf,
    pub pdf_ocr: bool,
}
impl SavePick {
    pub fn is_pdf(&self) -> bool {
        self.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
    }
}
pub fn ask_save(owner: HWND, name: &str, hdr: bool) -> Option<SavePick> {
    unsafe {
        let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL).ok()?;
        let mut t = vec![
            (w!("PNG"), w!("*.png")),
            (w!("JPEG"), w!("*.jpg")),
            (w!("PDF (searchable OCR)"), w!("*.pdf")),
            (w!("PDF (image only)"), w!("*.pdf")),
            (w!("BMP"), w!("*.bmp")),
            (w!("TIFF"), w!("*.tif")),
        ];
        let pdf_image_idx = if hdr { 5u32 } else { 4u32 };
        if hdr {
            t.insert(0, (w!("HEIC (HDR)"), w!("*.heic")));
        }
        let t: Vec<_> = t.into_iter().map(|(n, s)| COMDLG_FILTERSPEC { pszName: n, pszSpec: s }).collect();
        d.SetFileTypes(&t).ok()?;
        d.SetDefaultExtension(if hdr { w!("heic") } else { w!("png") }).ok()?;
        d.SetFileName(&HSTRING::from(name)).ok()?;
        d.Show(Some(owner)).ok()?;
        let kind = d.GetFileTypeIndex().unwrap_or(1);
        let path = path_of(&d.GetResult().ok()?)?;
        Some(SavePick { path, pdf_ocr: kind != pdf_image_idx })
    }
}
pub fn ask_save_pdf(owner: HWND, name: &str) -> Option<SavePick> {
    unsafe {
        let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_ALL).ok()?;
        let t = [
            COMDLG_FILTERSPEC { pszName: w!("PDF (searchable OCR)"), pszSpec: w!("*.pdf") },
            COMDLG_FILTERSPEC { pszName: w!("PDF (image only)"), pszSpec: w!("*.pdf") },
        ];
        d.SetFileTypes(&t).ok()?;
        d.SetDefaultExtension(w!("pdf")).ok()?;
        d.SetFileName(&HSTRING::from(name)).ok()?;
        d.Show(Some(owner)).ok()?;
        let kind = d.GetFileTypeIndex().unwrap_or(1);
        let path = path_of(&d.GetResult().ok()?)?;
        Some(SavePick { path, pdf_ocr: kind != 2 })
    }
}
/// Suggested file name without a folder.
pub fn file_name(cfg: &Config, meta: &Meta) -> String {
    output_path(&cfg.save_dir, &cfg.filename_template, "png", meta).file_stem().unwrap_or_default().to_string_lossy().into()
}

pub fn font_families() -> Vec<String> {
    let mut v = vec![UI_FONT.to_string()];
    unsafe {
        let mut c = None;
        if gpu().dwrite.GetSystemFontCollection(&mut c, false).is_ok() {
            let Some(c): Option<IDWriteFontCollection> = c else { return v };
            for i in 0..c.GetFontFamilyCount() {
                let name = (|| {
                    let n = c.GetFontFamily(i)?.GetFamilyNames()?;
                    let mut b = vec![0u16; n.GetStringLength(0)? as usize + 1];
                    n.GetString(0, &mut b)?;
                    windows::core::Result::Ok(String::from_utf16_lossy(&b[..b.len() - 1]))
                })();
                v.extend(name);
            }
        }
    }
    v[1..].sort_by_key(|s| s.to_lowercase());
    v.dedup();
    v
}

/// The picture of a system cursor, with transparency.
pub fn cursor_image(id: PCWSTR) -> Option<Image> {
    thread_local!(static SEEN: RefCell<HashMap<usize, Image>> = RefCell::new(HashMap::new()));
    let k = id.0 as usize;
    if let Some(i) = SEEN.with_borrow(|s| s.get(&k).cloned()) {
        return Some(i);
    }
    let i = unsafe { icon_pixels(HICON(LoadCursorW(None, id).ok()?.0))? };
    SEEN.with_borrow_mut(|s| s.insert(k, i.clone()));
    Some(i)
}
/// Paint on black and on white: the difference gives the alpha for every cursor kind.
unsafe fn icon_pixels(h: HICON) -> Option<Image> {
    unsafe {
        let mut i = ICONINFO::default();
        GetIconInfo(h, &mut i).ok()?;
        let mut b = BITMAP::default();
        GetObjectW(i.hbmMask.into(), size_of::<BITMAP>() as i32, Some((&mut b as *mut BITMAP).cast()));
        let (w, h2) = (b.bmWidth, if i.hbmColor.is_invalid() { b.bmHeight / 2 } else { b.bmHeight });
        let _ = DeleteObject(i.hbmMask.into());
        if !i.hbmColor.is_invalid() {
            let _ = DeleteObject(i.hbmColor.into());
        }
        if w <= 0 || h2 <= 0 {
            return None;
        }
        let dc = CreateCompatibleDC(None);
        let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: w, biHeight: -h2, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
        let mut bits = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let old = SelectObject(dc, dib.into());
        let n = (w * h2 * 4) as usize;
        let shot = |v: u8| {
            let px = std::slice::from_raw_parts_mut(bits.cast::<u8>(), n);
            px.fill(v);
            let _ = DrawIconEx(dc, 0, 0, h, w, h2, 0, None, DI_NORMAL);
            let _ = GdiFlush();
            px.to_vec()
        };
        let (black, white) = (shot(0), shot(255));
        SelectObject(dc, old);
        let _ = DeleteObject(dib.into());
        let _ = DeleteDC(dc);
        let mut out = black.clone();
        for (o, wp) in out.chunks_exact_mut(4).zip(white.chunks_exact(4)) {
            let a = (0..3).map(|c| 255 - (wp[c] as i32 - o[c] as i32)).max().unwrap();
            if a > 255 {
                // An inverting pixel. Show it black.
                o.copy_from_slice(&[0, 0, 0, 255]);
            } else {
                o[3] = a as u8;
                (0..3).for_each(|c| o[c] = o[c].min(o[3]));
            }
        }
        Some(Image::new(w, h2, out))
    }
}
