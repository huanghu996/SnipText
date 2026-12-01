# SnipText 截图翻译助手

Windows x64 原生托盘工具。按一下快捷键，拖动鼠标框选屏幕，松开即可完成操作。

| 默认快捷键 | 操作 |
|---|---|
| **Alt + A** | 复制选区图片，用 Ctrl + V 粘贴 |
| **Alt + S** | 在本机识别文字并复制，保留换行 |
| **Alt + Q** | 显示识别原文和简体中文译文 |
| **Esc** | 取消框选，保留原剪贴板 |

## 安装和设置

从 [GitHub Releases](https://github.com/huanghu996/SnipText/releases/latest) 下载 **SnipText-Setup-x64.exe** 并运行。安装包包含截图助手和 OCR 引擎，可使用当前 Windows 账户安装。双击托盘图标打开设置，右键可快速切换识别语言。快捷键冲突时可为单个动作改绑。

- **提取文字**。在托盘的「识别语言」中选择英语、简中、繁中、日语、韩语或俄语。只有 OCR 或翻译动作会启动识别进程，识别完成后退出。
- **在线翻译**。在设置中填写兼容 Chat Completions 的 API 地址、模型名和密钥，例如使用 DeepSeek 服务。在线请求仅包含选区中识别出的文字。API 密钥按服务地址保存在当前用户的 Windows 凭据管理器。服务超时或报错时，原文仍可复制。[DeepSeek 接口说明](https://api-docs.deepseek.com/)
- **离线英译简中**。从同一发行页下载 **offline-en-zh-x64.zip**，解压到程序安装目录。默认得到 `%LOCALAPPDATA%\Programs\SnipText\offline\worker.py`，下次翻译时选择「离线」。压缩包包含 CPU 运行时、英中模型、分词与分句资源，可以断网首次运行。
- **启动与更新**。默认在 Windows 登录时启动，程序启动时和持续运行每 24 小时检查一次本仓库的正式版。打开托盘的「启动与更新」可以关闭登录启动或自动更新，也可以立即检查。下载完成后会校验 GitHub 提供的 SHA-256，等截图、翻译任务结束且相关窗口关闭时安装。新版启动失败会尝试回滚。应用设置保存在 `%LOCALAPPDATA%\SnipText\settings.json`。

## 显示与资源占用

框选使用显示器的物理像素坐标，支持跨屏选区、负坐标和不同的 Windows 缩放比例。HDR 显示器走 Windows Graphics Capture 的 FP16 路径，按该屏的 SDR 参考白亮度映射到普通应用和 OCR 使用的 sRGB 图片。剪贴板输出为 SDR 位图。受系统保护的窗口可能显示黑色。

普通截图只取一帧，完成裁剪后释放整屏缓冲。OCR 与离线翻译顺序执行，模型进程在任务完成后退出。8K 原始画面和大选区在处理时仍会占用较多内存。只需要一段文字时，直接框选段落可降低识别开销。

## 从源码构建

在 Windows x64 上使用稳定版 Rust、MSVC Build Tools 和 Windows SDK。下列 PowerShell 命令在项目根目录执行。OCR 与离线包构建脚本可在脚本所示的来源下载并校验依赖。

```powershell
cargo test --locked --release
cargo build --locked --release
.\scripts\prepare-ocr.ps1
Copy-Item target\release\sniptext.exe dist\SnipText.exe -Force
.\scripts\collect-notices.ps1
.\scripts\build-installer.ps1
```

制作安装包需要 Inno Setup 6。用 Python 3 运行 `scripts/prepare-offline.ps1` 可以单独生成离线组件。显示器硬件测试需在已登录的交互桌面执行 `cargo test --release live_fp16_monitor -- --ignored --nocapture`。更新替换与回滚验证可运行 `scripts/test-update-helper.ps1`。

## 发布更新

更新 Cargo.toml 中的版本并提交对应的 Cargo.lock，在 GitHub 创建同版本正式标签，例如 `v0.1.0`。将编译好的主程序另存为 **SnipText-windows-x64.exe**，与安装包和可选离线包一起上传到该 Release。自动更新替换主程序；首次安装使用安装包，OCR 与离线组件随各自的发行包分发。

项目复用了 [XCap](https://github.com/nashaofu/xcap)、[windows-rs](https://github.com/microsoft/windows-rs)、[RapidOCR-json](https://github.com/hiroi-sora/RapidOCR-json) 及 [Argos 英中模型](https://github.com/argosopentech/argospm-index)。OCR 与离线模型的授权说明随相应组件分发。
