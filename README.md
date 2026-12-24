# HyprCapture for Windows

Screenshots, annotation, recording and text recognition for Windows 11, written in Rust.
It is a Windows port of [HyprCapture](https://github.com/gfhdhytghd/HyprCapture) with the tools of the [ShareX](https://github.com/ShareX/ShareX) image editor.

## Install

Requirements: Rust (MSVC) to build, and FFmpeg for recording and HEIC.

```powershell
winget install Gyan.FFmpeg
cargo build --release
.\target\release\hyprcapture.exe
```

The program stays in the tray. Select "Settings" in the tray menu to change its options.
Keep `hyprcapture.exe` and `hcap.exe` in the same folder.

## Hotkeys

| Key | Action |
| --- | --- |
| PrintScreen | Select an area and edit it in place |
| Ctrl+PrintScreen | Edit the full screen |
| Alt+PrintScreen | Open the active window in the editor |
| Ctrl+Shift+PrintScreen | Scrolling capture |
| Alt+Shift+E | Start and stop a recording |
| Win+Shift+G | Start and stop a GIF recording |
| Win+Shift+, | Copy text from an area |

While you select an area, Space takes all screens and ` takes the current screen.

If another program such as ShareX uses a key, HyprCapture shows a message. Close that program or change the key in Settings.

A cross and dashed lines show the start point of an area. Turn them off with "Crosshair" in Settings.

## Window capture without a background

"App only" gives the window alone: no space, no shadow and no background. The corners are round and transparent; JPEG and BMP show them white. Turn it on in the capture toolbar, or as the default in Settings, Capture.

## Editor keys

The wheel scrolls, Shift+wheel scrolls to the side, and Ctrl+wheel zooms at the pointer. A pinch on a touchpad also zooms, and two fingers move the picture. To drag it, double tap and hold with any tool, or hold Space or the middle button. The Select tool also drags it from an empty place. Ctrl+0 fits the picture and Ctrl+1 shows it at 100%.
An editor window has no title bar. Drag the empty part of the top bar to move it, double-click there to maximize it, and press Esc to close it. Tab copies the color under the pointer.


The keys are the same as in ShareX: V select, R rectangle, E ellipse, L line, A arrow, F pen, T text, O balloon, N number, I image, J emoji, K cursor, D clone, H highlight, W eraser, B blur, P pixelate, M magnify, S spotlight, C crop, U cut out, X size.
Ctrl+Z undo, Ctrl+Y redo, Ctrl+C copy the image, Ctrl+Shift+C copy the drawing, Ctrl+S save, Ctrl+Shift+S save with a new name, Ctrl+P pin, Ctrl+Shift+P print, Shift+Delete clear.
Keys that ShareX does not have: Shift+H freehand highlighter, Shift+T live text, Shift+F effects, Q color.

The options of a tool are in the strip at the bottom of the window. The other tools, the light and dark look and the picture size are in the "..." menu.

### Ruler

Press Up or Down to measure a height under the pointer, Left or Right to measure a width. A click puts the measurement on the picture. Esc stops.

### Hide things

- Mosaic (P) and Blur (B) cover an area.
- Remove an object (G) fills an area from the colors around it. It works best on a plain background.
- Hide text (Shift+G) removes only the text in an area and keeps the shapes behind it.

### More than one capture

"Add a capture" in the bar takes another area and puts it on the same canvas. "Pin" keeps a picture on top of all windows: drag it, use the wheel to change its size, and Ctrl+wheel to make it transparent.

## File Explorer

Turn on "Show in File Explorer" in Settings, App. Then right-click an image or a video and select "Open with", HyprCapture, or "Edit with HyprCapture" under "Show more options". `hcap explorer on` and `hcap explorer off` do the same.

## Video editor

Click the thumbnail of a recording to open it. Drag the two handles to trim it. You can also change the speed, remove the sound, change the format, or send one frame to the picture editor.
Save writes a new file with `-edit` in its name next to the recording. The recording does not change.
Keys: Space play, Left and Right one frame (with Shift one second), I start, O end, M sound, E edit this frame, Ctrl+S save, Ctrl+C copy the file, Esc close.

## Settings

The Settings window has the common options and all shortcuts. `hcap settings` also opens it.
`%APPDATA%\hyprcapture\config.toml` holds every setting with its default value. The names follow `plugin.hyprcapture` in the original.
Select "Reload" in the tray menu after a hotkey change. Errors go to `hyprcapture.log` in the same folder.

## Scripts

`%APPDATA%\hyprcapture\init.rn` is a [Rune](https://rune-rs.github.io) script. It replaces the Lua API of the original.

```rust
pub fn main() {
    bind("Ctrl+Shift+4", || edit("region"));
    bind("Ctrl+Shift+5", || run("quick window --no-save"));
}

pub fn after_capture(shot) {
    exec("my-upload.exe", [shot.path]);
}
```

The first start writes a file that lists all functions.

## Command line

`hcap` controls the tray program. Run `hcap --help` for all commands.

```powershell
hcap edit region
hcap quick window --no-save
hcap shot region -o shot.png
hcap record-toggle
hcap state --follow
```

## Differences from the original

- Left out, because they need Hyprland or Linux: Hymission stage, workspaces, hyprpm, Nix, the FIFO export pipe and the NPU echo model. Echo cancellation uses the one in Windows.
- Text recognition uses Windows OCR by default. Tesseract, PaddleOCR and your own command also work.
- The ShareX effects are new implementations with the same names and settings, so results can differ a little.
- ShareX upload is not included. Use `after_capture` to start an upload program.
- Effect names are in English in all languages.

## Licence

GPL-3.0. HyprCapture and ShareX are GPL-3.0 projects of their authors. The Allo font is under the SIL Open Font License, see `assets/fonts/OFL.txt`. The icons are drawn for this project after the shapes in Allo; the letter icons use its outlines.
