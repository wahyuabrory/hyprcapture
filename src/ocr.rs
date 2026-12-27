//! Text recognition engines and the live text layer.
use crate::config::*;
use crate::gfx::*;
use crate::i18n::tr;
use crate::img::Image;
use crate::win::*;
use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine as Windows;
use windows::Security::Cryptography::CryptographicBuffer;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::core::HSTRING;

pub const NO_WINDOW: u32 = 0x08000000;

#[derive(Clone, Debug)]
pub struct Word {
    pub text: String,
    pub r: RectF,
}
#[derive(Clone, Debug, Default)]
pub struct Line {
    pub words: Vec<Word>,
}
impl Line {
    fn rect(&self) -> RectF {
        self.words.iter().map(|w| w.r).reduce(|a, b| a.union(&b)).unwrap_or_default()
    }
    fn text(&self) -> String {
        let mut s = String::new();
        for w in &self.words {
            if !s.is_empty() && !(ends_cjk(&s) && starts_cjk(&w.text)) {
                s.push(' ');
            }
            s += &w.text;
        }
        s
    }
}
/// Recognised text. `plain` is set when the engine gave no positions.
#[derive(Clone, Debug, Default)]
pub struct Page {
    pub lines: Vec<Line>,
    pub plain: Option<String>,
}
fn cjk(c: char) -> bool {
    matches!(c as u32, 0x2e80..=0x9fff | 0xf900..=0xfaff | 0xff00..=0xffef | 0x20000..=0x323af)
}
fn ends_cjk(s: &str) -> bool {
    s.chars().last().is_some_and(cjk)
}
fn starts_cjk(s: &str) -> bool {
    s.chars().next().is_some_and(cjk)
}

/// Read a picked area and copy its text.
pub fn copy_text(img: Image) {
    crate::gfx::work(move || {
        let r = Config::load().and_then(|c| recognise(&img, &c)).and_then(|p| {
            let t = p.plain.unwrap_or_else(|| p.lines.iter().map(Line::text).collect::<Vec<_>>().join("\n"));
            if !t.trim().is_empty() {
                crate::clip::set_text(&t)?;
            }
            Ok(t)
        });
        match r {
            Ok(t) if t.trim().is_empty() => crate::output::toast(&tr("No text found"), "", None),
            Ok(t) => crate::output::toast(&tr("Copied"), &t.chars().take(200).collect::<String>(), None),
            Err(e) => crate::output::toast(&tr("OCR failed"), &format!("{e:#}"), None),
        }
    });
}
pub fn recognise(img: &Image, c: &Config) -> Result<Page> {
    let page = match c.ocr_engine {
        OcrEngine::Windows => by_windows(img, &c.ocr_languages),
        e => {
            // The other engines read a file.
            let dir = std::env::temp_dir().join(format!("hyprcapture-ocr-{}-{:?}", std::process::id(), Instant::now()).replace([':', ' ', '{', '}', '.', ','], ""));
            std::fs::create_dir_all(&dir)?;
            let file = dir.join("image.png");
            let r = img.sdr().save(&file).and_then(|_| match e {
                OcrEngine::Tesseract => by_tesseract(&file, c),
                OcrEngine::Paddle => by_paddle(&file, &dir, c),
                _ => by_command(&file, c),
            });
            let _ = std::fs::remove_dir_all(&dir);
            r
        }
    }?;
    Ok(page)
}
fn by_windows_one(engine: &Windows, img: &Image, max: i32) -> Result<Page> {
    // Small interface text reads better at twice the size.
    let k = if img.w.max(img.h) * 2 <= max && (img.w as i64 * img.h as i64) < 9_000_000 { 2.0 } else { (max as f32 / img.w.max(img.h) as f32).min(1.0) };
    let big = if k == 1.0 { img.sdr() } else { img.sdr().scaled((img.w as f32 * k) as i32, (img.h as f32 * k) as i32)? };
    let buf = CryptographicBuffer::CreateFromByteArray(&big.px)?;
    let bmp = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(&buf, BitmapPixelFormat::Bgra8, big.w, big.h, BitmapAlphaMode::Premultiplied)?;
    let out = engine.RecognizeAsync(&bmp)?.join()?;
    let mut page = Page::default();
    for l in out.Lines()? {
        let mut line = Line::default();
        for w in l.Words()? {
            let r = w.BoundingRect()?;
            line.words.push(Word { text: w.Text()?.to_string(), r: RectF::new(r.X / k, r.Y / k, r.Width / k, r.Height / k) });
        }
        if !line.words.is_empty() {
            page.lines.push(line);
        }
    }
    Ok(page)
}
fn by_windows(img: &Image, langs: &str) -> Result<Page> {
    let max = Windows::MaxImageDimension()? as i32;
    let own = langs.split(['+', ',', ' ']).filter(|l| l.contains('-') || l.len() == 2).find_map(|l| {
        let l = Language::CreateLanguage(&HSTRING::from(l)).ok()?;
        Windows::TryCreateFromLanguage(&l).ok()
    });
    let engine = own.map_or_else(Windows::TryCreateFromUserProfileLanguages, Ok).context("Install an OCR language in Windows Settings > Time & language")?;
    if img.h <= max {
        return by_windows_one(&engine, img, max);
    }
    // Tall scrolling captures exceed MaxImageDimension; OCR in overlapping vertical strips at full clarity.
    let tile_h = if img.w * 2 <= max { (max / 2).clamp(800, 1800) } else { max.min(2400) };
    let overlap = 120.min(tile_h / 4);
    let step = (tile_h - overlap).max(1);
    let mut page = Page::default();
    let mut y0 = 0;
    while y0 < img.h {
        let y1 = (y0 + tile_h).min(img.h);
        let own_top = if y0 == 0 { f32::NEG_INFINITY } else { y0 as f32 + overlap as f32 * 0.5 };
        let own_bot = if y1 >= img.h { f32::INFINITY } else { (y0 + step) as f32 + overlap as f32 * 0.5 };
        let strip = img.crop(crate::img::Rect::new(0, y0, img.w, y1 - y0));
        let sub = by_windows_one(&engine, &strip, max)?;
        for mut line in sub.lines {
            for w in &mut line.words {
                w.r.y += y0 as f32;
            }
            let r = line.rect();
            let cy = r.y + r.h * 0.5;
            if cy >= own_top && cy < own_bot {
                page.lines.push(line);
            }
        }
        if y1 >= img.h {
            break;
        }
        y0 += step;
    }
    Ok(page)
}
/// Run a program with a deadline. Its error text becomes the error.
fn run(mut cmd: Command, stdin: Option<String>, secs: u32) -> Result<String> {
    let name = cmd.get_program().to_string_lossy().to_string();
    let mut p = cmd
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(NO_WINDOW)
        .spawn()
        .with_context(|| format!("Cannot start {name}"))?;
    if let Some(s) = stdin {
        p.stdin.take().unwrap().write_all(s.as_bytes())?;
    }
    let read = |mut r: Box<dyn std::io::Read + Send>| {
        std::thread::spawn(move || {
            let mut v = vec![];
            let _ = std::io::Read::read_to_end(&mut r, &mut v);
            String::from_utf8_lossy(&v).to_string()
        })
    };
    let (o, e) = (read(Box::new(p.stdout.take().unwrap())), read(Box::new(p.stderr.take().unwrap())));
    let end = Instant::now() + Duration::from_secs(secs as u64);
    let st = loop {
        if let Some(s) = p.try_wait()? {
            break s;
        }
        if Instant::now() > end {
            let _ = p.kill();
            let _ = p.wait();
            bail!("{name} did not finish in {secs} s");
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    let (o, e) = (o.join().unwrap_or_default(), e.join().unwrap_or_default());
    if !st.success() {
        bail!("{name}: {}", e.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("failed").chars().take(300).collect::<String>());
    }
    Ok(o)
}
fn by_tesseract(file: &Path, c: &Config) -> Result<Page> {
    let mut cmd = Command::new("tesseract");
    cmd.arg(file).args(["stdout", "-l", &c.ocr_languages, "tsv"]);
    let out = run(cmd, None, c.ocr_timeout)?;
    let mut page = Page::default();
    let mut key = String::new();
    for l in out.lines().skip(1) {
        let f: Vec<&str> = l.trim_end_matches('\r').split('\t').collect();
        if f.len() != 12 || f[0] != "5" || f[11].trim().is_empty() {
            continue;
        }
        let k = f[1..5].join("/");
        if k != key {
            page.lines.push(Line::default());
            key = k;
        }
        let n = |i: usize| f[i].parse::<f32>().unwrap_or(0.0);
        page.lines.last_mut().unwrap().words.push(Word { text: f[11].into(), r: RectF::new(n(6), n(7), n(8), n(9)) });
    }
    Ok(page)
}
/// `[x0,y0,x1,y1]` or a list of points.
fn shape(v: &Value) -> Option<RectF> {
    let a = v.as_array()?;
    if a.len() == 4 && a[0].is_number() {
        let n: Vec<f32> = a.iter().filter_map(|n| n.as_f64().map(|n| n as f32)).collect();
        return (n.len() == 4).then(|| RectF::from_points((n[0], n[1]), (n[2], n[3])));
    }
    a.iter()
        .filter_map(|p| Some((p.get(0)?.as_f64()? as f32, p.get(1)?.as_f64()? as f32)))
        .map(|p| RectF::new(p.0, p.1, 0.0, 0.0))
        .reduce(|a, b| a.union(&b))
}
/// One line, cut into words by the share of characters when the engine gives none.
fn line_of(text: &str, r: RectF, words: Vec<Word>) -> Line {
    if !words.is_empty() {
        return Line { words };
    }
    let n = text.chars().count().max(1) as f32;
    let mut line = Line::default();
    let mut at = 0.0;
    for part in text.split_inclusive(' ') {
        let k = part.chars().count() as f32;
        let t = part.trim();
        if !t.is_empty() {
            line.words.push(Word { text: t.into(), r: RectF::new(r.x + r.w * at / n, r.y, r.w * t.chars().count() as f32 / n, r.h) });
        }
        at += k;
    }
    line
}
fn words_of(texts: Option<&Value>, boxes: Option<&Value>) -> Vec<Word> {
    let (Some(t), Some(b)) = (texts.and_then(Value::as_array), boxes.and_then(Value::as_array)) else { return vec![] };
    t.iter().zip(b).filter_map(|(t, b)| Some(Word { text: t.as_str()?.trim().into(), r: shape(b)? })).filter(|w| !w.text.is_empty()).collect()
}
/// Collect lines from the known response shapes: PaddleX arrays, or objects with text and poly.
fn collect(v: &Value, page: &mut Page) {
    match v {
        Value::Array(a) => a.iter().for_each(|v| collect(v, page)),
        Value::Object(o) => {
            if let (Some(t), Some(p)) = (o.get("rec_texts").and_then(Value::as_array), o.get("rec_polys").or(o.get("rec_boxes")).and_then(Value::as_array)) {
                for (i, (t, p)) in t.iter().zip(p).enumerate() {
                    if let (Some(t), Some(r)) = (t.as_str(), shape(p)) {
                        let w = words_of(o.get("text_word").and_then(|v| v.get(i)), o.get("text_word_boxes").and_then(|v| v.get(i)));
                        page.lines.push(line_of(t, r, w));
                    }
                }
            } else if let (Some(t), Some(r)) = (o.get("text").and_then(Value::as_str), o.get("poly").or(o.get("box")).and_then(shape)) {
                let w = o.get("words").and_then(Value::as_array).map(|w| {
                    w.iter().filter_map(|w| Some(Word { text: w.get("text")?.as_str()?.into(), r: shape(w.get("box").or(w.get("poly"))?)? })).collect()
                });
                page.lines.push(line_of(t, r, w.unwrap_or_default()));
            } else {
                o.values().for_each(|v| collect(v, page));
            }
        }
        _ => {}
    }
}
fn base64(v: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(v.len() * 4 / 3 + 4);
    for c in v.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            s.push(if i > c.len() { '=' } else { T[(n >> (18 - 6 * i) & 63) as usize] as char });
        }
    }
    s
}
fn by_paddle(file: &Path, dir: &Path, c: &Config) -> Result<Page> {
    let mut page = Page::default();
    if c.ocr_api_url.is_empty() {
        let mut cmd = Command::new("paddleocr");
        cmd.arg("ocr").arg("-i").arg(file).arg("--save_path").arg(dir).args(["--return_word_box", "true"]);
        run(cmd, None, c.ocr_timeout)?;
        for f in std::fs::read_dir(dir)?.flatten().filter(|f| f.path().extension().is_some_and(|e| e == "json")) {
            collect(&serde_json::from_slice(&std::fs::read(f.path())?)?, &mut page);
        }
        return Ok(page);
    }
    let body = dir.join("body.json");
    let json = serde_json::json!({"file": base64(&std::fs::read(file)?), "fileType": 1, "useDocOrientationClassify": false, "useDocUnwarping": false, "useTextlineOrientation": false, "visualize": false, "returnWordBox": true});
    std::fs::write(&body, json.to_string())?;
    if [&c.ocr_api_url, &c.ocr_api_key].iter().any(|s| s.contains(['\n', '\r', '\0'])) {
        bail!("The OCR address or key has a line break");
    }
    let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    // The key goes through standard input, so other programs cannot see it in the command line.
    let post = |simple: bool| {
        let mut conf = format!("url = {}\nsilent\nshow-error\nfail-with-body\nmax-time = {}\n", q(&c.ocr_api_url), c.ocr_timeout);
        if !c.ocr_api_key.is_empty() {
            conf += &format!("header = {}\nheader = {}\n", q(&format!("Authorization: Bearer {}", c.ocr_api_key)), q(&format!("X-API-Key: {}", c.ocr_api_key)));
        }
        conf += &if simple {
            format!("form = {}\n", q(&format!("file=@{}", file.display())))
        } else {
            format!("header = \"Content-Type: application/json\"\ndata-binary = {}\n", q(&format!("@{}", body.display())))
        };
        let mut cmd = Command::new("curl.exe");
        cmd.args(["-K", "-"]);
        run(cmd, Some(conf), c.ocr_timeout + 2)
    };
    let mut last = anyhow!("The OCR service gave no text data");
    for simple in [false, true] {
        match post(simple).and_then(|t| Ok(serde_json::from_str::<Value>(&t)?)) {
            Ok(v) => {
                collect(&v, &mut page);
                if !page.lines.is_empty() || !simple {
                    if !page.lines.is_empty() || v.get("result").is_some() {
                        return Ok(page);
                    }
                } else {
                    return Ok(page);
                }
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}
fn by_command(file: &Path, c: &Config) -> Result<Page> {
    let args = split_args(&c.ocr_command);
    let Some((prog, rest)) = args.split_first() else { bail!("Set ocr_command in config.toml") };
    let mut cmd = Command::new(prog);
    cmd.args(rest.iter().map(|a| a.replace("{image}", &file.to_string_lossy())));
    let out = run(cmd, None, c.ocr_timeout)?;
    let mut page = Page::default();
    if c.ocr_output == OcrOutput::Text {
        page.plain = Some(out.trim().into());
    } else {
        for (i, l) in out.lines().enumerate().filter(|l| !l.1.trim().is_empty()) {
            collect(&serde_json::from_str(l).with_context(|| format!("OCR output line {} is not JSON", i + 1))?, &mut page);
        }
    }
    Ok(page)
}
/// Split on spaces outside double quotes. No shell runs.
pub fn split_args(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut quoted, mut any) = (vec![], String::new(), false, false);
    for ch in s.chars() {
        match ch {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    out.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        out.push(cur);
    }
    out
}

/// Join wrapped lines into paragraphs, as a document would copy.
pub fn flow(lines: &[(String, RectF)]) -> String {
    let mut out = String::new();
    for (i, (t, r)) in lines.iter().enumerate() {
        if i > 0 {
            let (pt, p) = &lines[i - 1];
            let h = p.h.max(1.0);
            let gap = r.y - p.b();
            // Another line on the same row: a table cell or column.
            let same_row = r.cy() > p.y && r.cy() < p.b();
            let widest = lines.iter().filter(|l| (l.1.x - p.x).abs() < h * 2.0).map(|l| l.1.r()).fold(p.r(), f32::max);
            let wraps = p.w > h * 12.0 && widest - p.r() < h * 3.0 && (r.x - p.x).abs() < h * 1.2 && gap < h * 0.9 && (r.h - p.h).abs() < h * 0.35;
            let stops = pt.ends_with(['.', ':', ';', '!', '?', '。', '：']) && widest - p.r() > h;
            let item = t.starts_with(['•', '-', '*', '·']) || t.split(['.', ')']).next().is_some_and(|n| !n.is_empty() && n.len() < 4 && n.chars().all(|c| c.is_ascii_digit()) && t.len() > n.len());
            if same_row && r.x > p.r() {
                out.push('\t');
            } else if wraps && !stops && !item {
                if out.ends_with('-') && t.starts_with(char::is_lowercase) {
                    out.pop();
                } else if !(ends_cjk(&out) && starts_cjk(t)) {
                    out.push(' ');
                }
            } else {
                out.push('\n');
                if gap > h * 1.1 {
                    out.push('\n');
                }
            }
        }
        out += t;
    }
    out
}

/// A position in the text: line, word, character.
type At = (usize, usize, usize);
pub struct LiveText {
    page: Page,
    rx: Option<mpsc::Receiver<Result<Page>>>,
    copy_all: bool,
    anchor: At,
    caret: At,
    drag: bool,
    note: Option<String>,
    pub finished: bool,
    born: Instant,
    shown: Option<Instant>,
}
impl LiveText {
    pub fn start(img: &Image, copy_all: bool) -> Self {
        let (tx, rx) = mpsc::channel();
        let img = img.sdr();
        crate::gfx::work(move || {
            let _ = tx.send(Config::load().and_then(|c| recognise(&img, &c)));
        });
        Self { page: Page::default(), rx: Some(rx), copy_all, anchor: (0, 0, 0), caret: (0, 0, 0), drag: false, note: None, finished: false, born: Instant::now(), shown: None }
    }
    pub fn busy(&self) -> bool {
        self.rx.is_some() || self.shown.is_some_and(|s| s.elapsed().as_millis() < 250)
    }
    fn copy(&mut self, s: String) {
        let n = s.chars().count();
        self.note = Some(match crate::clip::set_text(&s) {
            Ok(()) => tr("Copied %1 characters").replace("%1", &n.to_string()),
            Err(e) => format!("{e:#}"),
        });
    }
    fn all(&self) -> String {
        flow(&self.page.lines.iter().map(|l| (l.text(), l.rect())).collect::<Vec<_>>())
    }
    /// A message for the user when something finished.
    pub fn poll(&mut self) -> Option<String> {
        if let Some(r) = self.rx.as_ref().and_then(|r| r.try_recv().ok()) {
            self.rx = None;
            self.shown = Some(Instant::now());
            match r {
                Err(e) => {
                    self.finished = true;
                    return Some(format!("{}: {e:#}", tr("OCR failed")));
                }
                Ok(p) => {
                    self.page = p;
                    // Reading order: rows from top to bottom inside each column the engine found.
                    self.page.lines.retain(|l| !l.words.is_empty());
                    if let Some(t) = self.page.plain.clone() {
                        self.finished = true;
                        self.copy(t);
                    } else if self.page.lines.is_empty() {
                        self.finished = true;
                        return Some(tr("No text found"));
                    } else if self.copy_all {
                        self.finished = true;
                        let t = self.all();
                        self.copy(t);
                    }
                }
            }
        }
        self.note.take()
    }
    fn hit(&self, q: P) -> Option<At> {
        let (mut best, mut at) = (f32::MAX, None);
        for (i, l) in self.page.lines.iter().enumerate() {
            for (j, w) in l.words.iter().enumerate() {
                let dx = (w.r.x - q.0).max(q.0 - w.r.r()).max(0.0);
                let dy = (w.r.y - q.1).max(q.1 - w.r.b()).max(0.0);
                let d = dx + dy * 4.0;
                if d < best {
                    best = d;
                    let n = w.text.chars().count() as f32;
                    at = Some((i, j, (((q.0 - w.r.x) / w.r.w.max(1.0)).clamp(0.0, 1.0) * n).round() as usize));
                }
            }
        }
        at
    }
    fn range(&self) -> (At, At) {
        (self.anchor.min(self.caret), self.anchor.max(self.caret))
    }
    /// The selected characters of a word.
    fn part(&self, i: usize, j: usize) -> Option<(usize, usize)> {
        let (a, b) = self.range();
        let n = self.page.lines[i].words[j].text.chars().count();
        let lo = if (i, j) > (a.0, a.1) { 0 } else if (i, j) == (a.0, a.1) { a.2 } else { return None };
        let hi = if (i, j) < (b.0, b.1) { n } else if (i, j) == (b.0, b.1) { b.2 } else { return None };
        (lo < hi).then_some((lo, hi.min(n)))
    }
    fn selected(&self) -> String {
        let mut v = vec![];
        for (i, l) in self.page.lines.iter().enumerate() {
            let words: Vec<Word> = l
                .words
                .iter()
                .enumerate()
                .filter_map(|(j, w)| {
                    let (a, b) = self.part(i, j)?;
                    Some(Word { text: w.text.chars().skip(a).take(b - a).collect(), r: w.r })
                })
                .collect();
            if !words.is_empty() {
                v.push((Line { words }.text(), l.rect()));
            }
        }
        flow(&v)
    }
    fn select_all(&mut self) {
        self.anchor = (0, 0, 0);
        self.caret = (usize::MAX, 0, 0);
    }
    /// `q` is the pointer in picture pixels. True when the event is used.
    pub fn event(&mut self, ev: &Ev, q: P) -> bool {
        match ev {
            Ev::Down(Btn::Left) => {
                if let Some(at) = self.hit(q) {
                    self.caret = at;
                    if !shift() {
                        self.anchor = at;
                    }
                    self.drag = true;
                }
                true
            }
            Ev::Move(_) if self.drag => {
                if let Some(at) = self.hit(q) {
                    self.caret = at;
                }
                true
            }
            Ev::Up(Btn::Left) => std::mem::replace(&mut self.drag, false),
            Ev::Double => {
                if let Some((i, j, _)) = self.hit(q) {
                    self.anchor = (i, j, 0);
                    self.caret = (i, j, usize::MAX);
                    self.drag = false;
                }
                true
            }
            Ev::Key(VK_A) if ctrl() => {
                self.select_all();
                true
            }
            Ev::Key(VK_C) if ctrl() => {
                let s = self.selected();
                let s = if s.is_empty() { self.all() } else { s };
                self.copy(s);
                true
            }
            _ => false,
        }
    }
    pub fn paint(&self, c: &Canvas, size: P, accent: Color, zoom: f32) {
        if self.rx.is_some() {
            // A soft band moves over the picture while the engine reads.
            let t = (self.born.elapsed().as_secs_f32() / 1.3).fract();
            let h = size.1 * 0.22;
            let y = -h + (size.1 + h) * t;
            c.clip(RectF::new(0.0, 0.0, size.0, size.1), || {
                c.gradient(RectF::new(0.0, y, size.0, h), (0.0, y), (0.0, y + h), &[(0.0, alpha(accent, 0.0)), (0.85, alpha(accent, 0.22)), (1.0, alpha(accent, 0.0))]);
            });
            return;
        }
        let k = self.shown.map_or(1.0, |s| crate::ui::ease(s.elapsed().as_secs_f32() / 0.2));
        for (i, l) in self.page.lines.iter().enumerate() {
            let r = l.rect().inset(-2.0);
            c.rrect(r, 3.0 / zoom.min(1.0), alpha(accent, 0.1 * k));
            for (j, w) in l.words.iter().enumerate() {
                if let Some((a, b)) = self.part(i, j) {
                    let n = w.text.chars().count() as f32;
                    // Fill the space to the next word when the selection goes on.
                    let next = if b as f32 == n { l.words.get(j + 1).filter(|_| self.part(i, j + 1).is_some()).map(|n| n.r.x) } else { None };
                    let x0 = w.r.x + w.r.w * a as f32 / n;
                    let x1 = next.unwrap_or(w.r.x + w.r.w * b as f32 / n);
                    c.fill(RectF::new(x0, r.y, x1 - x0, r.h), alpha(accent, 0.42));
                }
            }
        }
    }
}
