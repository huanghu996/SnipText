# SnipText

[English](README.md) | [简体中文](README.zh-CN.md) | **繁體中文** | [日本語](README.ja.md)

SnipText 是一款 Windows 上的截圖、**文字辨識**和**翻譯**工具。它常駐在系統匣，按下快速鍵框選螢幕上的一塊區域就能使用。

[下載安裝程式](https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe) · [使用說明（簡體中文）](https://huanghu996.github.io/SnipText/) · [版本記錄](https://github.com/huanghu996/SnipText/releases)

主要特色：

- **截圖**：點兩下或拖曳選取、跨螢幕選取、複製圖片、儲存 PNG、HDR 螢幕自動轉換
- **文字辨識**：離線辨識、中英混排、繁體中文、日文、韓文、俄文、辨識後自動複製，表格會以 Markdown 表格輸出
- **翻譯**：內建離線英翻中、相容 Chat Completions 的線上服務、多個服務依序嘗試

## 安裝

下載 [SnipText-Setup-x64.exe](https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe) 執行即可，適用於 64 位元 Windows。安裝後程式會自行檢查更新。

## 使用方式

詳細用法請參閱 [使用說明 👉](https://huanghu996.github.io/SnipText/)（簡體中文）。

SnipText 啟動後，系統匣會出現一個圖示。按兩下開啟設定，按右鍵開啟選單。

| 功能 | 預設快速鍵 | 說明 |
|---|---|---|
| 截圖 | `Alt + A` | 框選後在工具列點「完成」複製圖片，點「儲存」存成 PNG。按 `Enter` 複製，按 `Esc` 取消。 |
| 文字辨識 | `Alt + S` | 框選完成即開始辨識，文字會自動複製到剪貼簿，可以直接貼上。 |
| 截圖翻譯 | `Alt + Q` | 框選完成即辨識並翻譯。預設英文譯成中文，中文譯成英文。 |

結果視窗會出現在選取區旁邊。點選視窗外或按 `Esc` 關閉。

不設定線上服務也能把英文翻成中文，離線也可使用。要翻譯其他語言，請在設定的「翻譯」頁新增線上服務，參見 [翻譯](https://huanghu996.github.io/SnipText/translate.html)。

## 從原始碼編譯

需要 Windows x64、穩定版 Rust、MSVC Build Tools 和 Windows SDK。

```powershell
cargo build --locked --release
```

測試、製作安裝程式和發佈流程請見 [開發與發佈](https://huanghu996.github.io/SnipText/development.html)。

## 致謝

- [XCap](https://github.com/nashaofu/xcap) 和 [windows-rs](https://github.com/microsoft/windows-rs)：截圖和系統介面
- [RapidOCR-json](https://github.com/hiroi-sora/RapidOCR-json)：執行 PaddleOCR 模型進行文字辨識
- [Argos Translate](https://github.com/argosopentech/argospm-index)：本機英翻中模型
- [ring](https://github.com/briansmith/ring)：加密設定備份

各元件的授權說明隨安裝程式一起發佈，也可以在設定的「關於」中檢視。
