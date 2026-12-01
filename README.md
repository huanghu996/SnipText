# SnipText 截图翻译助手

**[下载 Windows 64 位安装包](https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe)**

按 **Alt + A**，在想截的区域点一下，松开鼠标，移到对角再点一下。第一下定起点，移动时能看到选区，第二下点完，工具条就出现在鼠标旁。习惯按住左键拖选也可以。

| 我想做什么 | 按什么 | 选好区域后会怎样 |
|---|---|---|
| 截一张图 | **Alt + A** | 鼠标旁会出现工具条。点 **✓ 完成** 复制图片，或点 **保存** 把它存成 PNG。 |
| 复制图里的字 | **Alt + S** | 文字会自动复制，选区旁会留一个小窗显示结果。点屏幕上任何地方就能关掉它。点回文档时，光标也会照常落下，接着就能粘贴。 |
| 看中文翻译 | **Alt + Q** | 选区旁的小窗直接显示简体中文译文。原文还在屏幕上，可以对照着看。点屏幕任意位置收起译文。 |

开始截图时屏幕会变暗，框里的内容保持原来的亮度。用 **Alt + A** 框好后，也可以点 **提取文字** 或 **翻译** 直接处理同一块选区。按 **Enter** 复制截图，按 **Esc** 或点 **×** 取消。用 **Alt + S** 或 **Alt + Q** 选好区域就执行，点两下或拖选都可以。

识别和翻译的结果窗都跟选框一样宽、一样高。框一行字，出来的就是一条窄窗；框一整段，窗口也会跟着变大。文字放不下时，在窗内滚动就能继续看。

## 第一次用翻译

**只想把英文翻成中文，可以直接按 Alt + Q 框选。** 安装包自带本地英译中引擎，无需密钥，断网也能用。从旧版自动升级、电脑里还没有本地组件时，第一次用本地翻译需要联网补齐。

要翻译其他语言，或者想优先用自己的在线服务，可以这样设置。

1. 双击托盘图标，左边选「翻译」，点服务列表下面的「添加」。
2. 给服务起个容易认的名字，填入服务商提供的 API 地址和模型名称。需要密钥的填上 API 密钥。支持兼容 Chat Completions 的服务，也可以用本机运行的接口。
3. 可以添加多个服务，用「上移」「下移」排好顺序，点「保存设置」。

按列表顺序翻译时，第一个成功的服务会显示译文。遇到超时、限流或不支持的语言，会继续试下一项。「本地英译中」默认排在最后，不能删除。把它上移到第一位，英文就会优先在电脑上翻译。想全程离线，在「翻译模式」选「仅用本地英译中」。

在线翻译只发送框里识别出的文字，图片留在本机。升级后会保留已有服务和顺序。服务列表记在 `%LOCALAPPDATA%\SnipText\settings.json`，每个服务的密钥单独保存在 Windows 凭据管理器。更换 API 地址后，需要重新填那项服务的密钥。

## 常用设置

双击托盘图标打开设置。左边选分类，右边改选项。可以一次改好几个分类，最后点「保存设置」；点「取消」会放弃这次的修改。

- **改截图保存位置**。在左边选「截图」，找到「截图保存位置」，点「选择文件夹」。默认是 Windows 的「下载」文件夹。临时把一张图存到别处，下次仍会从设好的文件夹打开。
- **挑选截图按钮**。「截图」页可以勾选工具条上的按钮，至少留一个。隐藏了完成或取消，也能用 Enter 和 Esc。
- **换识别语言**。「文字识别」页默认选「中英文」，可以直接框住「按 Ctrl+C 复制」这样的混排文字。也能选英语、繁体中文、日语、韩语或俄语。右键托盘图标也能直接切换。
- **换快捷键**。在要修改的功能页改组合键，比如去「翻译」改 Alt+Q。如果别的软件已经占了某个键，SnipText 会提示你。
- **文字识别用不了**。程序会在启动时检查组件，缺少文件时会从 GitHub 补齐。也可以在「文字识别」页手动检查和修复。
- **开机启动和更新**。默认登录 Windows 就会启动，启动时和之后每 24 小时会去 GitHub 看看有没有新版。有更新时，等当前任务结束、相关窗口关掉后再安装。右键图标选「启动与更新」，可以关闭自动更新，也可以点「立即检查」。

平时只有托盘小程序在等快捷键。第一次检查或识别组件变化时，会用一张内置小图试读，读完就退出。平常提取文字和离线翻译也都是用完就释放模型。两块屏幕的缩放比例可以不同，拖动鼠标时也能跨屏。HDR 屏幕上的截图会转成适合普通文档和聊天框的图片。

## 换电脑时怎么带走配置

在旧电脑先保存设置，再打开「配置迁移」，填写迁移密码，点「导出配置」。生成的 `.snipconfig` 会把快捷键、截图目录、翻译顺序和已保存的 API 密钥一起加密。

在新电脑打开「配置迁移」，输入同一个密码，点「导入配置」并选中备份。可以切换分类检查，最后点「保存设置」才会生效。原截图目录在新电脑上找不到时，会改用新电脑的「下载」文件夹。

设置最后的「关于我们」里可以查看开源组件和第三方许可，也可以访问作者主页，看看其他项目。[作者的 GitHub](https://github.com/huanghu996)

<details>
<summary>从源码编译，或发布新版本</summary>

在 Windows x64 上安装稳定版 Rust、MSVC Build Tools 和 Windows SDK。制作安装包还需要 Inno Setup 6。在项目根目录打开 PowerShell 后执行以下命令。

```powershell
cargo test --locked --release
cargo build --locked --release
.\scripts\prepare-ocr.ps1
.\scripts\package-ocr.ps1
.\scripts\prepare-offline.ps1
Copy-Item target\release\sniptext.exe dist\SnipText.exe -Force
.\scripts\collect-notices.ps1
.\scripts\build-installer.ps1
```

安装包会生成在 `dist/SnipText-Setup-x64.exe`。制作离线翻译包需要 Python 3，脚本为 `scripts/prepare-offline.ps1`。显示器实机测试用 `cargo test --release live_fp16_monitor -- --ignored --nocapture`，更新与回滚测试用 `scripts/test-update-helper.ps1`。

发布前更新 Cargo.toml 中的版本号并提交对应的 Cargo.lock。创建同版本 GitHub 正式发行版，把主程序另存为 `SnipText-windows-x64.exe`，和安装包、离线翻译包一起上传。已安装的程序会下载这个单独的 exe 来更新。文字识别修复包叫 `SnipText-ocr-x64.zip`，发布位置、大小和 SHA-256 固定在 `src/ocr_download.rs` 中。更换它时要一起更新这三项。

截图使用 [XCap](https://github.com/nashaofu/xcap) 和 [windows-rs](https://github.com/microsoft/windows-rs)，文字识别使用 [RapidOCR-json](https://github.com/hiroi-sora/RapidOCR-json)，英译中使用 [Argos 模型](https://github.com/argosopentech/argospm-index)。授权说明随各组件一起分发。

</details>
