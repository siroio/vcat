# vcat

1コマずつ前後に移動できる動画プレイヤーです。2本の動画を同期して左右で見比べられます。

**ダウンロード**　[先行版 v0.1.0-beta.3][release] · [導入と更新][install]

- [Windows x64 (.exe)][windows]
- [Apple Silicon Mac (.dmg)][mac]　macOS 15 以降

![vcat のレビュー画面。映像の右にマーカー一覧、下に繰り返す区間を表示](docs/player.png)

## 基本操作

動画やフォルダをドロップすると再生が始まり、同じフォルダの次の動画に自動で進みます。

| 操作 | キー |
| --- | --- |
| 再生・一時停止 | <kbd>Space</kbd> |
| 1コマ戻す・進める | <kbd>←</kbd> / <kbd>→</kbd>（長押し可） |
| 前の動画・次の動画 | <kbd>P</kbd> / <kbd>N</kbd> |
| レビューを開く | <kbd>F4</kbd> |
| 設定を開く | <kbd>F2</kbd> |

<kbd>R</kbd> で今のコマを左に固定し、<kbd>←</kbd> / <kbd>→</kbd> で右側だけ動かせます。<kbd>C</kbd> で通常表示に戻ります。

[操作ガイド](docs/GUIDE.md) · [デコーダーと音声][decoders] · [CLI・外部連携][cli] · [Lua プラグイン][lua] · [ビルド](docs/BUILD.md)

[windows]: https://github.com/siroio/vcat/releases/download/v0.1.0-beta.3/vcat-0.1.0-beta.3-windows-x64-setup.exe
[mac]: https://github.com/siroio/vcat/releases/download/v0.1.0-beta.3/vcat-0.1.0-beta.3-macos-arm64.dmg
[release]: https://github.com/siroio/vcat/releases/tag/v0.1.0-beta.3
[install]: https://github.com/siroio/vcat/blob/v0.1.0-beta.3/docs/INSTALL.md
[decoders]: https://github.com/siroio/vcat/blob/v0.1.0-beta.3/docs/DECODERS.md
[cli]: https://github.com/siroio/vcat/blob/v0.1.0-beta.3/docs/CLI.md
[lua]: https://github.com/siroio/vcat/blob/v0.1.0-beta.3/docs/LUA.md
