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

The program stays in the tray. The tray menu has "Start with Windows", the settings file and the script file.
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

If another program such as ShareX uses a key, HyprCapture shows a message. Close that program or change the key in `config.toml`.

## Editor keys

The keys are the same as in ShareX: V select, R rectangle, E ellipse, L line, A arrow, F pen, T text, O balloon, N number, I image, J emoji, K cursor, D clone, H highlight, W eraser, B blur, P pixelate, M magnify, S spotlight, C crop, U cut out, X size.
Ctrl+Z undo, Ctrl+Y redo, Ctrl+C copy the image, Ctrl+Shift+C copy the drawing, Ctrl+S save, Ctrl+Shift+S save with a new name, Ctrl+P pin, Ctrl+Shift+P print, Shift+Delete clear.
Keys that ShareX does not have: Shift+H freehand highlighter, Shift+T live text, Shift+F effects, Q color.

## Settings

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
