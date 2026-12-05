# SnipText

[English](README.md) | **简体中文** | [繁體中文](README.zh-TW.md) | [日本語](README.ja.md)

SnipText 是一款 Windows 上的截图、**文字识别**和**翻译**工具。它待在托盘里，按快捷键框选屏幕上的一块区域就能用。

[下载安装包](https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe) · [使用文档](https://huanghu996.github.io/SnipText/) · [版本记录](https://github.com/huanghu996/SnipText/releases)

主要特性：

- **截图**：点两下或拖选、跨屏选区、复制图片、保存 PNG、HDR 屏幕自动转换
- **文字识别**：离线识别、中英混排、繁体中文、日语、韩语、俄语、识别后自动复制，表格会按 Markdown 表格输出
- **翻译**：自带离线英译中、兼容 Chat Completions 的在线服务、多个服务按顺序依次尝试

## 安装

下载 [SnipText-Setup-x64.exe](https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe) 运行即可，适用于 64 位 Windows。装好后程序会自己检查更新。

## 使用方法

详细用法请看文档 [👉 点此跳转文档](https://huanghu996.github.io/SnipText/)

SnipText 启动后，托盘里会出现一个图标。双击打开设置，右键打开菜单。

| 功能 | 默认快捷键 | 说明 |
|---|---|---|
| 截图 | `Alt + A` | 框好后在工具条上点「完成」复制图片，点「保存」存成 PNG。按 `Enter` 复制，按 `Esc` 取消。 |
| 文字识别 | `Alt + S` | 框好就开始识别，文字会自动复制到剪贴板，可以直接粘贴。 |
| 截图翻译 | `Alt + Q` | 框好就识别并翻译。英文默认译成中文，中文默认译成英文。 |

结果窗跟在选区旁边。点窗外或按 `Esc` 关闭。

不配置在线服务也能把英文翻成中文，断网也可以用。要翻其他语言，在设置的「翻译」页添加在线服务，参见 [翻译](https://huanghu996.github.io/SnipText/translate.html)。

## 从源码编译

需要 Windows x64、稳定版 Rust、MSVC Build Tools 和 Windows SDK。

```powershell
cargo build --locked --release
```

测试、制作安装包和发布流程见 [开发与发布](https://huanghu996.github.io/SnipText/development.html)。

## 感谢

- [XCap](https://github.com/nashaofu/xcap) 和 [windows-rs](https://github.com/microsoft/windows-rs)：截图和系统接口
- [RapidOCR-json](https://github.com/hiroi-sora/RapidOCR-json)：运行 PaddleOCR 模型进行文字识别
- [Argos Translate](https://github.com/argosopentech/argospm-index)：本地英译中模型
- [ring](https://github.com/briansmith/ring)：加密配置备份

各组件的授权说明随安装包一起分发，也可以在设置的「关于我们」里查看。
