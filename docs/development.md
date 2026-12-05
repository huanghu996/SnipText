---
title: 开发与发布
---

## 编译

需要 Windows x64、稳定版 Rust、MSVC Build Tools 和 Windows SDK。在项目根目录打开 PowerShell：

```powershell
cargo build --locked --release
```

## 测试

先准备测试用的公开组件，再运行测试：

```powershell
./scripts/prepare-test-assets.ps1
./scripts/test-windows.ps1
```

第一个脚本会下载并校验正式发布的文字识别包和离线翻译包。测试会用样图检查识别结果，在线翻译用模拟接口测试，不需要 API 密钥。

有 3 项测试需要单独运行：

- 鼠标框选：需要可交互的 Windows 桌面。
- HDR 截图：需要支持 HDR 的显卡和显示器，运行 `cargo test --release live_fp16_monitor -- --ignored --nocapture`。
- 从公网下载并修复识别组件。

表格模型测试需要先运行 `scripts/prepare-table.ps1` 准备组件，再运行 `cargo test real_model -- --ignored --nocapture`。

更新的安装、回滚和防篡改检查用 `scripts/test-update-helper.ps1`。

## 自动测试

每次推送代码或更新拉取请求，GitHub Actions 都会在 Windows 上编译并运行测试，然后检查更新的安装和回滚。打开一次运行，页面下方的 Windows-test-results 里有每项测试的结果。

[查看 Windows 自动测试](https://github.com/huanghu996/SnipText/actions/workflows/windows.yml)

## 制作安装包

还需要 Inno Setup 6 和 Python 3。

```powershell
cargo build --locked --release
.\scripts\prepare-ocr.ps1
.\scripts\prepare-table.ps1
.\scripts\package-ocr.ps1
.\scripts\prepare-offline.ps1
Copy-Item target\release\sniptext.exe dist\SnipText.exe -Force
.\scripts\collect-notices.ps1
.\scripts\build-installer.ps1
```

安装包生成在 `dist/SnipText-Setup-x64.exe`。

## 发布新版本

1. 修改 `Cargo.toml` 里的版本号，提交 `Cargo.toml` 和 `Cargo.lock`。
2. 推送后等 GitHub Actions 通过，下载它编译出的 `sniptext.exe`。
3. 创建同版本号的 GitHub 正式版本，把 exe 改名为 `SnipText-windows-x64.exe`，和安装包、离线翻译包 `offline-en-zh-x64.zip` 一起上传。

已安装的程序只下载 `SnipText-windows-x64.exe` 来更新。程序里的「下载完整安装包」链接指向最新版本的 `SnipText-Setup-x64.exe`，所以每个版本都要带上安装包。

文字识别修复包 `SnipText-ocr-x64.zip` 的下载地址、大小和 SHA-256 写在 `src/ocr_download.rs` 里，更换修复包时要同时修改这三项。离线翻译包的地址写在 `src/offline_bundle.rs` 里。

## 文档

这份文档在仓库的 `docs/` 目录，英文版在 `docs/en/`，由 GitHub Pages 发布。在仓库设置的 Pages 里，把来源设为 `main` 分支的 `/docs` 目录。
