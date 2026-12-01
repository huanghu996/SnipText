# SnipText 截图翻译助手

**[下载 Windows 64 位安装包](https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe)**

按 **Alt + A**，在想截的区域点一下，松开鼠标，移到对角再点一下。第一下定起点，移动时能看到选区，第二下点完，工具条就出现在鼠标旁。习惯按住左键拖选也可以。

| 我想做什么 | 按什么 | 选好区域后会怎样 |
|---|---|---|
| 截一张图 | **Alt + A** | 鼠标旁会出现工具条。点 **✓ 完成** 复制图片，或点 **保存** 把它存成 PNG。 |
| 复制图里的字 | **Alt + S** | 文字会自动复制，选区旁会留一个小窗显示结果。点屏幕上任何地方就能关掉它。点回文档时，光标也会照常落下，接着就能粘贴。 |
| 看中文翻译 | **Alt + Q** | 选区旁的小窗直接显示简体中文译文。原文还在屏幕上，可以对照着看。点屏幕任意位置收起译文。 |

开始截图时屏幕会变暗，框里的内容保持原来的亮度。用 **Alt + A** 框好后，也可以点 **提取文字** 或 **翻译** 直接处理同一块选区。按 **Enter** 复制截图，按 **Esc** 或点 **×** 取消。用 **Alt + S** 或 **Alt + Q** 选好区域就执行，点两下或拖选都可以。

## 第一次用翻译

**在线翻译只需要填一次自己的智谱 API Key。**

1. 双击任务栏右下角的 SnipText 图标，点「使用智谱免费模型」。
2. 点「获取智谱密钥」，登录自己的智谱账号，创建并复制一个 API Key。
3. 回到 SnipText，把它粘贴到「API 密钥」，点「保存设置」。按 **Alt + Q** 框一段外文就能看中文翻译了。

内置的模型是 **GLM-4-Flash-250414**。密钥保存在 Windows 凭据管理器里。在线翻译只发送框里识别出的文字，图片留在本机。已有其他兼容服务的地址、模型和密钥也可以继续用。[智谱免费模型说明](https://docs.bigmodel.cn/cn/guide/models/free/glm-4-flash-250414)

**离线翻译**适合只想把英语翻成中文的人，不用申请密钥。

1. 下载[离线英译中包](https://github.com/huanghu996/SnipText/releases/latest/download/offline-en-zh-x64.zip)。
2. 把压缩包里的 **offline** 文件夹放到 **SnipText.exe** 旁边。如果按默认位置安装，可以把 `%LOCALAPPDATA%\Programs\SnipText` 粘贴到文件资源管理器的地址栏，按回车打开。
3. 双击托盘图标，在「翻译模式」选「离线 · 英语译简中」，点「保存设置」。按 **Alt + Q** 框一段英文，断网也能看译文。

## 常用设置

- **换识别语言**。默认的「中英文」可以读简体中文、纯英文和中英混排。比如「按 Ctrl+C 复制」可以一次框住。双击托盘图标，在「识别语言」里也能选英语、繁体中文、日语、韩语或俄语，选好点「保存设置」。右键图标也能直接切换。
- **换快捷键**。双击图标打开设置，改掉对应的组合键，点「保存设置」。如果微信或别的软件已经占了某个键，SnipText 会告诉你是哪一个。
- **挑选截图按钮**。双击图标，在「截图工具条显示哪些按钮」里勾选常用功能，点「保存设置」。至少留一个按钮。即使隐藏了完成或取消，也能用 Enter 和 Esc。
- **改截图保存位置**。截图默认存到 Windows 的「下载」文件夹。双击托盘图标，在「截图保存位置」选一个文件夹，再点「保存设置」。以后点工具条的「保存」，都会先打开这个文件夹。某张图想另存到别处，也可以临时换位置。
- **文字识别用不了**。程序启动时会在后台检查。发现识别组件缺失或损坏，会从 GitHub 下载一份并校验。若当时断网，联网后右键托盘图标，点「检查并修复文字识别」。截图、保存图片照常可用。
- **开机启动和更新**。默认登录 Windows 就会启动，启动时和之后每 24 小时会去 GitHub 看看有没有新版。有更新时，等当前任务结束、相关窗口关掉后再安装。右键图标选「启动与更新」，可以关闭自动更新，也可以点「立即检查」。

平时只有托盘小程序在等快捷键。第一次检查或识别组件变化时，会用一张内置小图试读，读完就退出。平常提取文字和离线翻译也都是用完就释放模型。两块屏幕的缩放比例可以不同，拖动鼠标时也能跨屏。HDR 屏幕上的截图会转成适合普通文档和聊天框的图片。

<details>
<summary>从源码编译，或发布新版本</summary>

在 Windows x64 上安装稳定版 Rust、MSVC Build Tools 和 Windows SDK。制作安装包还需要 Inno Setup 6。在项目根目录打开 PowerShell 后执行以下命令。

```powershell
cargo test --locked --release
cargo build --locked --release
.\scripts\prepare-ocr.ps1
.\scripts\package-ocr.ps1
Copy-Item target\release\sniptext.exe dist\SnipText.exe -Force
.\scripts\collect-notices.ps1
.\scripts\build-installer.ps1
```

安装包会生成在 `dist/SnipText-Setup-x64.exe`。如果还要制作离线翻译包，安装 Python 3 后运行 `scripts/prepare-offline.ps1`。显示器实机测试用 `cargo test --release live_fp16_monitor -- --ignored --nocapture`，更新与回滚测试用 `scripts/test-update-helper.ps1`。

发布前更新 Cargo.toml 中的版本号并提交对应的 Cargo.lock。创建同版本 GitHub 正式发行版，把主程序另存为 `SnipText-windows-x64.exe`，和安装包、离线翻译包一起上传。已安装的程序会下载这个单独的 exe 来更新。文字识别修复包叫 `SnipText-ocr-x64.zip`，发布位置、大小和 SHA-256 固定在 `src/ocr_download.rs` 中。更换它时要一起更新这三项。

截图使用 [XCap](https://github.com/nashaofu/xcap) 和 [windows-rs](https://github.com/microsoft/windows-rs)，文字识别使用 [RapidOCR-json](https://github.com/hiroi-sora/RapidOCR-json)，英译中使用 [Argos 模型](https://github.com/argosopentech/argospm-index)。授权说明随各组件一起分发。

</details>
