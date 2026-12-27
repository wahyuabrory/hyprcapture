//! Public-ready video & screenshot upload: native Google OAuth 2.0 (loopback PKCE)
//! for Google Drive and YouTube Data API v3, plus any user-defined custom upload command.
//! Uses Windows built-in `curl.exe` so zero heavy HTTP/TLS/async crates are required.
use crate::config::{Config, YoutubePrivacy, dir};
use crate::output;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const SCOPES: &str = "https://www.googleapis.com/auth/drive.file https://www.googleapis.com/auth/youtube.upload";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_at: u64,
}

#[derive(Clone, Debug)]
pub enum UploadOutcome {
    /// Uploaded directly via API or custom command and copied share URL to clipboard.
    Url(String),
    /// No OAuth configured; opened the web upload page with the file copied/ready.
    OpenedWeb(String),
    /// Custom command succeeded without printing a URL.
    Done(String),
}

fn token_path() -> PathBuf {
    dir().join("upload-tokens.json")
}
fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
fn load_tokens() -> Option<Tokens> {
    let s = std::fs::read_to_string(token_path()).ok()?;
    serde_json::from_str(&s).ok()
}
fn save_tokens(t: &Tokens) -> Result<()> {
    std::fs::create_dir_all(dir())?;
    std::fs::write(token_path(), serde_json::to_string_pretty(t)?)?;
    Ok(())
}
pub fn google_signed_in() -> bool {
    load_tokens().is_some_and(|t| !t.refresh_token.is_empty() || (!t.access_token.is_empty() && t.expires_at > now_secs() + 30))
}
pub fn google_sign_out() {
    let _ = std::fs::remove_file(token_path());
}

/// Import Google Cloud Desktop OAuth credentials (`client_secret_*.json`).
pub fn import_google_client_json(path: &Path) -> Result<(String, String)> {
    let raw = std::fs::read_to_string(path).with_context(|| format!("Cannot read {}", path.display()))?;
    let v: serde_json::Value = serde_json::from_str(&raw).context("Invalid JSON file")?;
    let obj = v.get("installed").or_else(|| v.get("web")).unwrap_or(&v);
    let id = obj.get("client_id").and_then(|x| x.as_str()).context("JSON is missing client_id")?.trim().to_string();
    let secret = obj.get("client_secret").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    if id.is_empty() {
        bail!("client_id is empty");
    }
    Ok((id, secret))
}

fn curl() -> Command {
    let mut c = Command::new("curl.exe");
    c.creation_flags(crate::ocr::NO_WINDOW).args(["-sS", "--fail-with-body"]);
    c
}

/// Run Google OAuth 2.0 Loopback + PKCE sign-in in the user's default browser.
pub fn sign_in_google(cfg: &Config) -> Result<()> {
    let client_id = cfg.upload_google_client_id.trim();
    if client_id.is_empty() {
        bail!("Set your Google OAuth Client ID (or import client_secret.json) in Settings > Upload first");
    }
    let listener = TcpListener::bind("127.0.0.1:0").context("Cannot bind local loopback port")?;
    let port = listener.local_addr()?.port();
    let redirect = format!("http://127.0.0.1:{port}");

    let verifier = random_token(48);
    let challenge = base64url(&sha256(verifier.as_bytes()));
    let state = random_token(24);

    let url = format!(
        "{AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&code_challenge={}&code_challenge_method=S256&state={}",
        url_enc(client_id),
        url_enc(&redirect),
        url_enc(SCOPES),
        url_enc(&challenge),
        url_enc(&state),
    );
    output::open_url(&url);

    // Wait up to 3 minutes for the browser redirect.
    listener.set_nonblocking(true)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(180);
    let mut stream = loop {
        match listener.accept() {
            Ok((s, _)) => break s,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if std::time::Instant::now() >= deadline {
                    bail!("Google sign-in timed out");
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => return Err(e.into()),
        }
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = [0u8; 4096];
    let n = stream.read(&mut buf).unwrap_or(0);
    let req = String::from_utf8_lossy(&buf[..n]);
    let target = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
    let query = target.split_once('?').map_or("", |x| x.1);

    let mut code = String::new();
    let mut got_state = String::new();
    let mut err = String::new();
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "code" => code = url_dec(v),
                "state" => got_state = url_dec(v),
                "error" => err = url_dec(v),
                _ => {}
            }
        }
    }

    let ok_html = if !code.is_empty() && got_state == state {
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n\
         <!doctype html><body style='font-family:system-ui;background:#141416;color:#f4f4f5;display:grid;place-items:center;height:100vh;margin:0'>\
         <div><h2>Signed in to HyprCapture</h2><p>You can close this tab and return to the app.</p></div></body>"
    } else {
        "HTTP/1.1 400 Bad Request\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n\
         <!doctype html><body style='font-family:system-ui;background:#141416;color:#f4f4f5;display:grid;place-items:center;height:100vh;margin:0'>\
         <div><h2>Sign-in was not completed</h2><p>You can close this tab and try again.</p></div></body>"
    };
    let _ = stream.write_all(ok_html.as_bytes());
    let _ = stream.flush();

    if !err.is_empty() {
        bail!("Google sign-in denied: {err}");
    }
    if code.is_empty() || got_state != state {
        bail!("Invalid OAuth callback response");
    }

    let mut form = format!(
        "client_id={}&code={}&code_verifier={}&grant_type=authorization_code&redirect_uri={}",
        url_enc(client_id),
        url_enc(&code),
        url_enc(&verifier),
        url_enc(&redirect),
    );
    let secret = cfg.upload_google_client_secret.trim();
    if !secret.is_empty() {
        form.push_str("&client_secret=");
        form.push_str(&url_enc(secret));
    }
    let out = curl().args(["-X", "POST", TOKEN_URL, "-H", "Content-Type: application/x-www-form-urlencoded", "--data", &form]).output()?;
    if !out.status.success() {
        bail!("Token exchange failed: {}", String::from_utf8_lossy(&out.stdout).trim());
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).context("Invalid token JSON")?;
    let access_token = v["access_token"].as_str().context("Missing access_token")?.to_string();
    let refresh_token = v["refresh_token"].as_str().unwrap_or("").to_string();
    let expires_in = v["expires_in"].as_u64().unwrap_or(3600);
    let prev = load_tokens().unwrap_or_default();
    save_tokens(&Tokens {
        access_token,
        refresh_token: if refresh_token.is_empty() { prev.refresh_token } else { refresh_token },
        expires_at: now_secs() + expires_in,
    })
}

fn fresh_access_token(cfg: &Config) -> Result<String> {
    let mut tok = load_tokens().context("Not signed in to Google")?;
    if !tok.access_token.is_empty() && tok.expires_at > now_secs() + 60 {
        return Ok(tok.access_token);
    }
    if tok.refresh_token.is_empty() {
        bail!("Google session expired; sign in again in Settings > Upload");
    }
    let client_id = cfg.upload_google_client_id.trim();
    if client_id.is_empty() {
        bail!("Missing Google Client ID in Settings > Upload");
    }
    let mut form = format!(
        "client_id={}&refresh_token={}&grant_type=refresh_token",
        url_enc(client_id),
        url_enc(&tok.refresh_token),
    );
    let secret = cfg.upload_google_client_secret.trim();
    if !secret.is_empty() {
        form.push_str("&client_secret=");
        form.push_str(&url_enc(secret));
    }
    let out = curl().args(["-X", "POST", TOKEN_URL, "-H", "Content-Type: application/x-www-form-urlencoded", "--data", &form]).output()?;
    if !out.status.success() {
        bail!("Token refresh failed: {}", String::from_utf8_lossy(&out.stdout).trim());
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    tok.access_token = v["access_token"].as_str().context("Missing refreshed access_token")?.to_string();
    tok.expires_at = now_secs() + v["expires_in"].as_u64().unwrap_or(3600);
    save_tokens(&tok)?;
    Ok(tok.access_token)
}

fn mime_of(path: &Path) -> &'static str {
    match path.extension().map(|e| e.to_string_lossy().to_lowercase()).as_deref() {
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("mkv") => "video/x-matroska",
        Some("gif") => "image/gif",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// Upload `path` to Google Drive via resumable upload, or open Drive web if not signed in.
pub fn upload_google_drive(path: &Path, cfg: &Config) -> Result<UploadOutcome> {
    if !google_signed_in() {
        let _ = crate::clip::set_file(path);
        output::show_in_folder(path);
        output::open_url("https://drive.google.com/drive/my-drive");
        return Ok(UploadOutcome::OpenedWeb("Opened Google Drive (sign in via Settings > Upload for 1-click)".into()));
    }
    let token = fresh_access_token(cfg)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mime = mime_of(path);
    let len = std::fs::metadata(path)?.len();
    let meta = serde_json::json!({ "name": name }).to_string();

    // Step 1: initiate resumable upload session.
    let hdr_file = std::env::temp_dir().join(format!("hyprcapture-drive-hdr-{}.txt", std::process::id()));
    let init = curl()
        .args([
            "-X", "POST",
            "https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable&fields=id,webViewLink",
            "-H", &format!("Authorization: Bearer {token}"),
            "-H", "Content-Type: application/json; charset=UTF-8",
            "-H", &format!("X-Upload-Content-Type: {mime}"),
            "-H", &format!("X-Upload-Content-Length: {len}"),
            "-D", &hdr_file.to_string_lossy(),
            "--data", &meta,
        ])
        .output()?;
    let hdrs = std::fs::read_to_string(&hdr_file).unwrap_or_default();
    let _ = std::fs::remove_file(&hdr_file);
    if !init.status.success() {
        bail!("Drive upload init failed: {}", String::from_utf8_lossy(&init.stdout).trim());
    }
    let location = hdrs
        .lines()
        .find_map(|l| l.strip_prefix("location:").or_else(|| l.strip_prefix("Location:")))
        .map(str::trim)
        .context("Drive did not return upload URL")?
        .to_string();

    // Step 2: stream file bytes.
    let up = curl()
        .args([
            "-X", "PUT",
            &location,
            "-H", &format!("Content-Type: {mime}"),
            "--data-binary", &format!("@{}", path.display()),
        ])
        .output()?;
    if !up.status.success() {
        bail!("Drive upload failed: {}", String::from_utf8_lossy(&up.stdout).trim());
    }
    let v: serde_json::Value = serde_json::from_slice(&up.stdout).context("Invalid Drive response")?;
    let id = v["id"].as_str().context("Missing Drive file id")?;
    let link = v["webViewLink"].as_str().map(str::to_string).unwrap_or_else(|| format!("https://drive.google.com/file/d/{id}/view"));

    if cfg.upload_drive_public {
        let perm = r#"{"role":"reader","type":"anyone"}"#;
        let _ = curl()
            .args([
                "-X", "POST",
                &format!("https://www.googleapis.com/drive/v3/files/{id}/permissions"),
                "-H", &format!("Authorization: Bearer {token}"),
                "-H", "Content-Type: application/json",
                "--data", perm,
            ])
            .output();
    }
    let _ = crate::clip::set_text(&link);
    Ok(UploadOutcome::Url(link))
}

/// Upload `path` to YouTube Data API v3, or open YouTube Studio if not signed in.
pub fn upload_youtube(path: &Path, title: &str, cfg: &Config) -> Result<UploadOutcome> {
    if !google_signed_in() {
        let _ = crate::clip::set_file(path);
        output::show_in_folder(path);
        output::open_url("https://studio.youtube.com/channel/UC/videos/upload?d=ud");
        return Ok(UploadOutcome::OpenedWeb("Opened YouTube Studio (sign in via Settings > Upload for 1-click)".into()));
    }
    let token = fresh_access_token(cfg)?;
    let mime = mime_of(path);
    let len = std::fs::metadata(path)?.len();
    let privacy = match cfg.upload_youtube_privacy {
        YoutubePrivacy::Unlisted => "unlisted",
        YoutubePrivacy::Private => "private",
        YoutubePrivacy::Public => "public",
    };
    let meta = serde_json::json!({
        "snippet": { "title": title, "description": "Recorded with HyprCapture" },
        "status": { "privacyStatus": privacy }
    })
    .to_string();

    let hdr_file = std::env::temp_dir().join(format!("hyprcapture-yt-hdr-{}.txt", std::process::id()));
    let init = curl()
        .args([
            "-X", "POST",
            "https://www.googleapis.com/upload/youtube/v3/videos?uploadType=resumable&part=snippet,status",
            "-H", &format!("Authorization: Bearer {token}"),
            "-H", "Content-Type: application/json; charset=UTF-8",
            "-H", &format!("X-Upload-Content-Type: {mime}"),
            "-H", &format!("X-Upload-Content-Length: {len}"),
            "-D", &hdr_file.to_string_lossy(),
            "--data", &meta,
        ])
        .output()?;
    let hdrs = std::fs::read_to_string(&hdr_file).unwrap_or_default();
    let _ = std::fs::remove_file(&hdr_file);
    if !init.status.success() {
        bail!("YouTube upload init failed: {}", String::from_utf8_lossy(&init.stdout).trim());
    }
    let location = hdrs
        .lines()
        .find_map(|l| l.strip_prefix("location:").or_else(|| l.strip_prefix("Location:")))
        .map(str::trim)
        .context("YouTube did not return upload URL")?
        .to_string();

    let up = curl()
        .args([
            "-X", "PUT",
            &location,
            "-H", &format!("Content-Type: {mime}"),
            "--data-binary", &format!("@{}", path.display()),
        ])
        .output()?;
    if !up.status.success() {
        bail!("YouTube upload failed: {}", String::from_utf8_lossy(&up.stdout).trim());
    }
    let v: serde_json::Value = serde_json::from_slice(&up.stdout).context("Invalid YouTube response")?;
    let id = v["id"].as_str().context("Missing YouTube video id")?;
    let link = format!("https://youtu.be/{id}");
    let _ = crate::clip::set_text(&link);
    Ok(UploadOutcome::Url(link))
}

/// Upload `path` to any Amazon S3 / Cloudflare R2 / Backblaze B2 / MinIO / Spaces bucket using AWS SigV4.
pub fn upload_s3(path: &Path, cfg: &Config) -> Result<UploadOutcome> {
    let endpoint = cfg.upload_s3_endpoint.trim().trim_end_matches('/');
    let bucket = cfg.upload_s3_bucket.trim().trim_matches('/');
    let region = if cfg.upload_s3_region.trim().is_empty() { "auto" } else { cfg.upload_s3_region.trim() };
    let access_key = cfg.upload_s3_access_key.trim();
    let secret_key = cfg.upload_s3_secret_key.trim();
    if endpoint.is_empty() || bucket.is_empty() || access_key.is_empty() || secret_key.is_empty() {
        bail!("Set S3 Endpoint, Bucket, Access Key, and Secret Key in Settings > Upload first");
    }
    let host = endpoint
        .strip_prefix("https://")
        .or_else(|| endpoint.strip_prefix("http://"))
        .unwrap_or(endpoint)
        .split('/')
        .next()
        .context("Invalid S3 endpoint URL")?;

    let fname = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let key = format!("hyprcapture/{fname}");
    let encoded_key: String = key.split('/').map(url_enc).collect::<Vec<_>>().join("/");
    let canonical_uri = format!("/{}/{}", url_enc(bucket), encoded_key);
    let put_url = format!("{endpoint}{canonical_uri}");

    let payload_hash = hex(&sha256_file(path)?);
    let (amz_date, date_stamp) = utc_sigv4_timestamps();
    let mime = mime_of(path);

    let canonical_headers = format!("content-type:{mime}\nhost:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n");
    let signed_headers = "content-type;host;x-amz-content-sha256;x-amz-date";
    let canonical_request = format!("PUT\n{canonical_uri}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}");

    let scope = format!("{date_stamp}/{region}/s3/aws4_request");
    let string_to_sign = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", hex(&sha256(canonical_request.as_bytes())));

    let k_date = hmac_sha256(format!("AWS4{secret_key}").as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let auth = format!("AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={signed_headers}, Signature={signature}");
    let out = curl()
        .args([
            "-X", "PUT",
            &put_url,
            "-H", &format!("Content-Type: {mime}"),
            "-H", &format!("x-amz-content-sha256: {payload_hash}"),
            "-H", &format!("x-amz-date: {amz_date}"),
            "-H", &format!("Authorization: {auth}"),
            "--data-binary", &format!("@{}", path.display()),
        ])
        .output()?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stdout);
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("S3 upload failed: {}", if msg.trim().is_empty() { err.trim() } else { msg.trim() });
    }

    let public_base = cfg.upload_s3_public_url.trim().trim_end_matches('/');
    let url = if !public_base.is_empty() {
        format!("{public_base}/{encoded_key}")
    } else {
        put_url
    };
    let _ = crate::clip::set_text(&url);
    Ok(UploadOutcome::Url(url))
}

fn utc_sigv4_timestamps() -> (String, String) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetSystemTime() };
    (
        format!("{:04}{:02}{:02}T{:02}{:02}{:02}Z", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond),
        format!("{:04}{:02}{:02}", t.wYear, t.wMonth, t.wDay),
    )
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        let h = sha256(key);
        k[..32].copy_from_slice(&h);
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(data);
    let inner_hash = sha256(&inner);
    let mut outer = Vec::with_capacity(96);
    outer.extend_from_slice(&opad);
    outer.extend_from_slice(&inner_hash);
    sha256(&outer)
}

fn sha256_file(path: &Path) -> Result<[u8; 32]> {
    let mut f = std::fs::File::open(path).with_context(|| format!("Cannot read {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finish())
}

/// Run the user's configured custom upload command (substituting `{file}`), copying any printed URL.
pub fn upload_custom(path: &Path, cfg: &Config) -> Result<UploadOutcome> {
    let tpl = cfg.upload_custom_command.trim();
    if tpl.is_empty() {
        bail!("Set a custom upload command in Settings > Upload first");
    }
    let quoted = format!("\"{}\"", path.display());
    let cmd = if tpl.contains("{file}") { tpl.replace("{file}", &quoted) } else { format!("{tpl} {quoted}") };
    let out = Command::new("cmd.exe")
        .creation_flags(crate::ocr::NO_WINDOW)
        .args(["/C", &cmd])
        .stdin(Stdio::null())
        .output()
        .context("Cannot start custom upload command")?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        bail!("Upload command failed: {}", if stderr.is_empty() { stdout } else { stderr });
    }
    if let Some(url) = stdout.split_whitespace().find(|w| w.starts_with("https://") || w.starts_with("http://")) {
        let url = url.trim_matches(|c| matches!(c, '"' | '\'' | ',' | ')' | ']')).to_string();
        let _ = crate::clip::set_text(&url);
        return Ok(UploadOutcome::Url(url));
    }
    Ok(UploadOutcome::Done(if stdout.is_empty() { "Uploaded".into() } else { stdout.lines().last().unwrap_or("Uploaded").to_string() }))
}

// ---- minimal crypto/encoding helpers for PKCE S256 (zero external crates) ----
fn random_token(bytes: usize) -> String {
    let mut seed = now_secs() ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut raw = Vec::with_capacity(bytes);
    for i in 0..bytes {
        seed ^= (i as u64).wrapping_add(std::time::Instant::now().elapsed().as_nanos() as u64);
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        raw.push((seed & 0xFF) as u8);
    }
    base64url(&raw)
}

fn base64url(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity((data.len() * 4).div_ceil(3));
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(T[((n >> 6) & 63) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(T[(n & 63) as usize] as char);
        }
    }
    out
}

fn url_enc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn url_dec(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

struct Sha256 {
    h: [u32; 8],
    rem: [u8; 64],
    rem_len: usize,
    total: u64,
}
impl Sha256 {
    fn new() -> Self {
        Self {
            h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19],
            rem: [0; 64],
            rem_len: 0,
            total: 0,
        }
    }
    fn compress(&mut self, block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
            0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
            0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
            0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
            0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
            0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
            0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
        ];
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, v) in self.h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(v);
        }
    }
    fn update(&mut self, mut data: &[u8]) {
        self.total += data.len() as u64;
        if self.rem_len > 0 {
            let take = (64 - self.rem_len).min(data.len());
            self.rem[self.rem_len..self.rem_len + take].copy_from_slice(&data[..take]);
            self.rem_len += take;
            data = &data[take..];
            if self.rem_len == 64 {
                let blk = self.rem;
                self.compress(&blk);
                self.rem_len = 0;
            }
        }
        for chunk in data.chunks_exact(64) {
            self.compress(chunk.try_into().unwrap());
        }
        let tail = data.chunks_exact(64).remainder();
        if !tail.is_empty() {
            self.rem[..tail.len()].copy_from_slice(tail);
            self.rem_len = tail.len();
        }
    }
    fn finish(mut self) -> [u8; 32] {
        let bit_len = self.total * 8;
        self.update(&[0x80]);
        if self.rem_len > 56 {
            let pad = 64 - self.rem_len;
            self.update(&vec![0u8; pad]);
        }
        let pad = 56 - self.rem_len;
        self.update(&vec![0u8; pad]);
        self.update(&bit_len.to_be_bytes());
        let mut out = [0u8; 32];
        for (i, v) in self.h.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
        }
        out
    }
}

fn sha256(msg: &[u8]) -> [u8; 32] {
    let mut s = Sha256::new();
    s.update(msg);
    s.finish()
}
