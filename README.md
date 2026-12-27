# HyprCapture for Windows

Fast native screenshots, auto-scrolling capture, searchable PDF export, screen recording with a floating camera bubble, and a built-in video editor for Windows 11. Written in Rust with Direct2D and Direct3D11.

Idle memory sits at ~9.3 MB in the system tray, screen grabs complete in ~18 ms, and heavy modules (video editor, camera capture, waveform analysis, cloud upload) load only when opened.

![HyprCapture Image Editor](docs/image-editor.png)

## Quick start

1. Install [FFmpeg](https://www.gyan.dev/ffmpeg/builds/) (needed for recording, video editing, camera capture, and HEIC):

   ```powershell
   winget install Gyan.FFmpeg
   ```

2. Build and install with Windows UIAccess (allows hotkeys and capture to work over Task Manager, Services, and elevated terminals without UAC prompts) and a fast logon task:

   ```powershell
   cargo build --release --bins --features uiaccess
   powershell -ExecutionPolicy Bypass -File .\tools\install.ps1
   ```

   For a local portable build without UIAccess or Program Files installation:

   ```powershell
   cargo build --release
   .\target\release\hyprcapture.exe
   ```

Keep `hyprcapture.exe`, `hcap.exe`, and `hyprcapture-launcher.exe` in the same folder. HyprCapture stays in the tray; right-click the tray icon and open **Settings** to configure everything.

## Screenshots and image editor

| Action | Default shortcut |
| --- | --- |
| Select an area and edit in place | `PrintScreen` |
| Edit the full screen | `Ctrl+PrintScreen` |
| Capture the active window into the editor | `Alt+PrintScreen` |
| Scrolling capture (auto-scroll or manual) | `Ctrl+Shift+PrintScreen` |
| Copy text from any screen region (OCR) | `Win+Shift+,` |
| Start or stop screen recording | `Alt+Shift+E` |
| Start or stop GIF recording | `Win+Shift+G` |

While selecting an area, press `Space` for all monitors or `` ` `` for the current monitor.

### Clean window captures and scrolling

- **App only mode:** Captures the window alone with rounded transparent corners and no background or shadow. Toggle it in the capture bar or set it as default in **Settings > Capture**.
- **Auto-scroll capture:** Adaptive closed-loop scrolling targets ~35% of the capture height per step so consecutive frames keep 65% overlap, waits for smooth-scrolling browsers to settle, and stops automatically at the bottom of the page. Press `Space` to pause or switch to manual scrolling, `Enter` to finish, or `Esc` to cancel.
- **Searchable OCR PDF export:** Save any screenshot or long scrolling capture as **PDF (searchable OCR)** or **PDF (image only)** from Save As, the editor `...` menu, or **Settings > Save > Format**. Tall scrolling captures run OCR in overlapping full-resolution strips so text stays sharp, and the PDF embeds an invisible selectable Unicode text layer aligned to every word.

### Editor tools and navigation

- **Move and zoom:** Two-finger touchpad drag moves on both axes simultaneously; pinch or `Ctrl+wheel` zooms at the pointer. Hold `Space`, double-tap and drag, or drag with the middle mouse button to pan. `Ctrl+0` fits the image and `Ctrl+1` shows 100%.
- **Frameless window:** Drag the empty top bar to move, double-click to maximize, press `Tab` to copy the color under the pointer, and press `Esc` to close.
- **Drawing and redaction:** Select (`V`), Rectangle (`R`), Ellipse (`E`), Line (`L`), Arrow (`A`), Pen (`F`), Text (`T`), Balloon (`O`), Number (`N`), Image (`I`), Emoji (`J`), Cursor (`K`), Clone (`D`), Highlight (`H`), Freehand Highlighter (`Shift+H`), Eraser (`W`), Blur (`B`), Pixelate (`P`), Remove Object (`G`), Hide Text (`Shift+G`), Magnify (`M`), Spotlight (`S`), Crop (`C`), Cut Out (`U`), Live Text (`Shift+T`), Effects (`Shift+F`), Color (`Q`), and Backdrop.
- **Screen ruler:** Press `Up` or `Down` to measure vertical distance and `Left` or `Right` for horizontal distance. Click to stamp the measurement onto the image.
- **Pin and combine:** Click **Pin** (`Ctrl+P`) to keep a screenshot floating above all windows, or **Add a capture** to place multiple screenshots on the same canvas.

## Screen recording, camera bubble, and video editor

![HyprCapture Video Editor](docs/video-editor.png)

Click a recording's thumbnail, or right-click any video in File Explorer and choose **Edit with HyprCapture**, to open the video editor. Exports always write a new `-edit` file next to the original.

### Synced face and phone camera

Choose any DirectShow camera in **Settings > Record > Camera bubble** (built-in webcam, Camo phone camera, Windows Phone Link, NVIDIA Broadcast, or OBS Virtual Camera).

- During recording, a draggable floating bubble stays on screen and is excluded from the raw screen capture. Double-click or right-click the bubble to cycle **Circle**, **Rounded**, and **Phone frame** shapes.
- The camera records into a synced `.cam.mp4` sidecar file, so inside the video editor you can move, resize, mirror, switch shapes, switch per-segment layouts (**Bubble**, **Side by side**, **Hidden**), or attach an external phone video clip.

### Multi-track timeline and studio tools

- **Split, cut, and speed:** Press `S` to split at the playhead, `Del` or `X` to cut or restore a segment, and click the speed pill to adjust speed (`0.5x` to `4x`) per segment. Zoom the timeline with `Ctrl+wheel`.
- **Audio waveform and silence trim:** The timeline renders the clip's audio waveform. Click **Trim silence** to cut dead-air pauses automatically (reversible per segment or with `Ctrl+Z`).
- **Spring zooms, connected pans, and motion blur:** Mouse clicks recorded during capture load automatically; click **Auto-zoom clicks** (or press `Z`) to create zoom keyframes driven by damped harmonic spring physics (`Smooth`, `Snappy`, or `Cinematic` presets), connected smooth pans between nearby zooms, velocity-scaled motion blur during transitions, and direct native-resolution cubic sampling so zoomed text stays sharp.
- **Smooth vector cursor effects:** Recordings log a lightweight cursor trail so the editor can render a spring-smoothed vector pointer (never pixelates under zoom) with adjustable size, velocity sway, click bounce, and click ripples.
- **Crop, rotate, blur, and timed overlays:** Crop directly on the video, rotate 90 degrees, flip horizontally or vertically, draw blur or solid redaction boxes, and place timed text callouts, arrows, or highlight boxes.
- **Auto-caption and subtitles:** Generate timed captions automatically (uses an optional OpenAI/Groq Whisper API key in **Settings > Upload**, local `whisper` CLI if installed, or built-in Windows Speech Recognition with no setup). Burned captions highlight words as they are spoken inside a dark rounded pill, and `.srt` files can be imported or exported.
- **Backdrop, color, and audio:** Add gradients, solid colors, or wallpaper images with padding, rounded corners, shadow, and aspect ratios (`Auto`, `16:9`, `9:16`, `1:1`, `4:3`). Adjust brightness, contrast, saturation, volume, voice enhance (denoise and loudness leveling), fade in/out, and an optional background music track.
- **Efficient export:** Simple trims and speed edits run directly in FFmpeg; visual compositions stream from Direct2D straight into hardware encoders (`NVENC`, `AMF`, `QSV`, or `libx264`) at below-normal process priority.

| Video editor shortcut | Action |
| --- | --- |
| `Space` | Play or pause |
| `Left` / `Right` | Step one frame (`Shift` for 1 second) |
| `I` / `O` | Set trim start or end |
| `S` | Split segment at playhead |
| `Del` / `X` | Cut or restore current segment |
| `Z` | Add zoom keyframe at playhead |
| `M` | Mute or unmute |
| `E` | Open current frame in the image editor |
| `Ctrl+Z` / `Ctrl+Y` | Undo or redo |
| `Ctrl+S` / `Ctrl+C` | Export file or export and copy file |

## Cloud upload and sharing

Open the **Share / Upload** menu in the video editor to export and share directly, copying the resulting link to your clipboard:

- **Google Drive:** Native loopback OAuth 2.0 (PKCE) resumable upload with optional public link sharing.
- **YouTube:** Direct resumable upload (`Unlisted`, `Private`, or `Public`). Without OAuth configured, both Drive and YouTube open their web upload pages with the exported file ready.
- **Amazon S3 and S3-compatible storage:** Native AWS SigV4 streaming upload for AWS S3, Cloudflare R2, Backblaze B2, MinIO, and DigitalOcean Spaces, with optional custom CDN public URL prefix.
- **Custom command:** Run any tool (such as `rclone` or a custom script) using `{file}` as the placeholder; any printed URL is copied automatically.

Configure credentials in **Settings > Upload**. Tokens stay local in `%APPDATA%\hyprcapture\upload-tokens.json`.

## Settings, File Explorer, and fast logon

![HyprCapture Settings](docs/settings.png)

- **Fast startup:** Turning on **Start with Windows** in **Settings > App** registers an immediate Task Scheduler logon task (bypassing Windows Explorer's startup queue) using `hyprcapture-launcher.exe` so HyprCapture launches right at sign-in with UIAccess active.
- **File Explorer menu:** Turn on **Show in File Explorer** in **Settings > App** (or run `hcap explorer on`) to open images and videos with HyprCapture from right-click menus.
- **Config file:** All settings live in `%APPDATA%\hyprcapture\config.toml`. Logs write to `%APPDATA%\hyprcapture\hyprcapture.log`.

## Automation: CLI and Rune scripts

`hcap` controls the running tray app from terminals, launchers, or scripts. Run `hcap --help` for the full command list:

```powershell
hcap edit region
hcap quick window --no-save
hcap quick fullscreen --save --no-copy -o capture.pdf
hcap image .\recording.mp4
hcap record-toggle
hcap state --follow
```

`%APPDATA%\hyprcapture\init.rn` supports [Rune](https://rune-rs.github.io) scripts for custom hotkeys and post-capture hooks:

```rust
pub fn main() {
    bind("Ctrl+Shift+4", || edit("region"));
    bind("Ctrl+Shift+5", || run("quick window --no-save"));
}

pub fn after_capture(shot) {
    exec("my-tool.exe", [shot.path]);
}
```

## License

GPL-3.0. Built as a Windows port inspired by [HyprCapture](https://github.com/gfhdhytghd/HyprCapture) and [ShareX](https://github.com/ShareX/ShareX). The bundled Allo font is under the SIL Open Font License (`assets/fonts/OFL.txt`).
