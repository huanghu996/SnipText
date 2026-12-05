# SnipText

**English** | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md) | [日本語](README.ja.md)

SnipText is a screenshot, **text recognition (OCR)** and **translation** tool for Windows. It lives in the system tray: press a hotkey, select an area of the screen, and you're done.

[Download installer](https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe) · [Documentation](https://huanghu996.github.io/SnipText/en/) · [Releases](https://github.com/huanghu996/SnipText/releases)

Highlights:

- **Screenshots**: click twice or drag to select, select across monitors, copy as image, save as PNG, automatic HDR conversion
- **Text recognition**: works offline, mixed Chinese and English, Traditional Chinese, Japanese, Korean, Russian, copies the result automatically; tables come out as Markdown tables
- **Translation**: built-in offline English-to-Chinese, any Chat Completions–compatible online service, multiple services tried in order

## Installation

Download and run [SnipText-Setup-x64.exe](https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe). It runs on 64-bit Windows and checks for updates on its own once installed.

## Usage

For the full guide, see the [documentation 👉](https://huanghu996.github.io/SnipText/en/).

Once SnipText is running, an icon appears in the tray. Double-click it to open the settings; right-click it to open the menu.

| Feature | Default hotkey | Description |
|---|---|---|
| Screenshot | `Alt + A` | After selecting, click "Done" on the toolbar to copy the image, or "Save" to save it as a PNG. Press `Enter` to copy, `Esc` to cancel. |
| Text recognition | `Alt + S` | Recognition starts as soon as you finish selecting. The text is copied to the clipboard automatically, ready to paste. |
| Screenshot translation | `Alt + Q` | Recognizes and translates as soon as you finish selecting. English is translated to Chinese and Chinese to English by default. |

The result window appears next to the selection. Click outside it or press `Esc` to close it.

English-to-Chinese translation works without any online service, even offline. To translate other languages, add an online service on the "Translate" page of the settings; see [Translation](https://huanghu996.github.io/SnipText/en/translate.html).

## Building from source

Requires Windows x64, stable Rust, MSVC Build Tools and the Windows SDK.

```powershell
cargo build --locked --release
```

For testing, packaging and the release process, see [Development and releases](https://huanghu996.github.io/SnipText/en/development.html).

## Acknowledgements

- [XCap](https://github.com/nashaofu/xcap) and [windows-rs](https://github.com/microsoft/windows-rs): screen capture and system APIs
- [RapidOCR-json](https://github.com/hiroi-sora/RapidOCR-json): runs the PaddleOCR models for text recognition
- [Argos Translate](https://github.com/argosopentech/argospm-index): local English-to-Chinese model
- [ring](https://github.com/briansmith/ring): encrypted configuration backups

License notices for each component ship with the installer and can also be viewed under "About" in the settings.
