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
| Ctrl+PrintScreen | Select an area and capture |
| Shift+PrintScreen | Capture the full screen |
| Alt+PrintScreen | Select an area and record |

If another program such as ShareX uses a key, HyprCapture shows a message. Close that program or change the key in `config.toml`.

## Editor keys

V select, R rectangle, E ellipse, A arrow, W line, D pen, H highlighter, T text, S balloon, B number, G mosaic, Shift+G blur, M magnify, Shift+B spotlight, I image, N emoji, K cursor, L clone, C crop, Shift+C cut out, O live text, P pin.
Ctrl+Shift+F opens the effects. Ctrl+C copies. Ctrl+Shift+S saves with a new name.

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

GPL-3.0. HyprCapture and ShareX are GPL-3.0 projects of their authors. The Allo font is under the SIL Open Font License, see `assets/fonts/OFL.txt`.
