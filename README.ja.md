# SnipText

[English](README.md) | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md) | **日本語**

SnipText は Windows 向けのスクリーンショット・**文字認識（OCR）**・**翻訳**ツールです。タスクトレイに常駐し、ショートカットキーを押して画面の範囲を選択するだけで使えます。

[インストーラーをダウンロード](https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe) · [ドキュメント（英語）](https://huanghu996.github.io/SnipText/en/) · [リリース履歴](https://github.com/huanghu996/SnipText/releases)

主な機能：

- **スクリーンショット**：2 回クリックまたはドラッグで選択、複数モニターにまたがる選択、画像としてコピー、PNG で保存、HDR 画面の自動変換
- **文字認識**：オフライン認識、中国語・英語の混在、繁体字中国語、日本語、韓国語、ロシア語、認識結果の自動コピー、表は Markdown の表として出力
- **翻訳**：オフラインの英中翻訳を内蔵、Chat Completions 互換のオンラインサービス、複数サービスを順番に試行

## インストール

[SnipText-Setup-x64.exe](https://github.com/huanghu996/SnipText/releases/latest/download/SnipText-Setup-x64.exe) をダウンロードして実行してください。64 ビット版 Windows に対応しています。インストール後は自動で更新を確認します。

## 使い方

詳しい使い方は [ドキュメント 👉](https://huanghu996.github.io/SnipText/en/)（英語）をご覧ください。

SnipText を起動すると、タスクトレイにアイコンが表示されます。ダブルクリックで設定を開き、右クリックでメニューを開きます。

| 機能 | 既定のショートカット | 説明 |
|---|---|---|
| スクリーンショット | `Alt + A` | 範囲を選択したら、ツールバーの「完了」で画像をコピー、「保存」で PNG として保存します。`Enter` でコピー、`Esc` でキャンセル。 |
| 文字認識 | `Alt + S` | 選択が終わるとすぐに認識を開始し、テキストを自動でクリップボードにコピーします。そのまま貼り付けられます。 |
| スクリーンショット翻訳 | `Alt + Q` | 選択が終わるとすぐに認識して翻訳します。既定では英語は中国語に、中国語は英語に翻訳します。 |

結果ウィンドウは選択範囲の横に表示されます。ウィンドウの外をクリックするか `Esc` を押すと閉じます。

オンラインサービスを設定しなくても、英語から中国語への翻訳はオフラインで使えます。他の言語を翻訳するには、設定の「翻訳」ページでオンラインサービスを追加してください。詳しくは [翻訳](https://huanghu996.github.io/SnipText/en/translate.html) をご覧ください。

## ソースからのビルド

Windows x64、安定版 Rust、MSVC Build Tools、Windows SDK が必要です。

```powershell
cargo build --locked --release
```

テスト、インストーラーの作成、リリース手順については [開発とリリース](https://huanghu996.github.io/SnipText/en/development.html) をご覧ください。

## 謝辞

- [XCap](https://github.com/nashaofu/xcap) と [windows-rs](https://github.com/microsoft/windows-rs)：画面キャプチャとシステム API
- [RapidOCR-json](https://github.com/hiroi-sora/RapidOCR-json)：PaddleOCR モデルによる文字認識
- [Argos Translate](https://github.com/argosopentech/argospm-index)：ローカルの英中翻訳モデル
- [ring](https://github.com/briansmith/ring)：設定バックアップの暗号化

各コンポーネントのライセンス表記はインストーラーに同梱されており、設定の「アプリ情報」からも確認できます。
