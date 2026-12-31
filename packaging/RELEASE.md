Windows x64 と Apple Silicon Mac 向けの先行版です。両方とも必要な動画・音声・字幕ライブラリを同梱しています。FFmpeg や Homebrew の追加インストールは不要です。

| OS | ダウンロード | インストール |
| --- | --- | --- |
| Windows x64 | [セットアップ（.exe）](https://github.com/siroio/vcat/releases/download/v@VERSION@/vcat-@VERSION@-windows-x64-setup.exe) | vcat を終了して実行します。現在のユーザーのスタートメニューに登録されます。 |
| macOS 15 以降・Apple Silicon | [ディスクイメージ（.dmg）](https://github.com/siroio/vcat/releases/download/v@VERSION@/vcat-@VERSION@-macos-arm64.dmg) | 開いて `vcat.app` を Applications にドラッグします。ディスクを取り出してから起動してください。 |

Windows 版は発行元の署名がありません。Mac 版はアドホック署名で、Developer ID 署名と Apple の公証は受けていません。OS が警告を表示したり起動を制限したりする場合があります。[Apple の案内](https://support.apple.com/ja-jp/guide/mac-help/mh40616/mac)と、下記のハッシュを確認してください。

### デコーダーと音声の設定

- F2 →「デコーダー」で形式ごとに実装を選べます。H.264 は CPU、HEVC は GPU 優先、AAC は `aac_fixed` など、形式名を検索して指定します。再生中の映像を切り替えても、現在のコマを引き継ぎます。
- F2 →「ミキサー」で出力レート、バッファ、左右の振り分け、バランス、プリアンプ、3バンド EQ を調整できます。既定では音色を変えません。
- 「保存」で次回も使えます。CLI からは `vcat ctl get decoders` で同梱の FFmpeg から選べる候補を確認できます。[設定と操作例](https://github.com/siroio/vcat/blob/v@VERSION@/docs/DECODERS.md)を参照してください。

### 以前の版から更新する

beta.2 では F2 →「アップデート」で先行版を含めて更新を確認し、ダウンロードと SHA-256 の照合ができます。beta.1 からは上の配布ファイルを取得してください。vcat をすべて終了してから上書きすると設定を引き継げます。

### 使い始める

動画やフォルダをウィンドウにドロップします。Space で再生・一時停止、左右の矢印で1コマずつ移動、F2 で設定を開けます。長い GOP の4K素材では、全コマの復元を優先するため逆送りが指定速度を下回ることがあります。

[導入・削除・CLI](https://github.com/siroio/vcat/blob/v@VERSION@/docs/INSTALL.md) · [操作ガイド](https://github.com/siroio/vcat/blob/v@VERSION@/README.md) · [ビルドと動作検証](https://github.com/siroio/vcat/actions/runs/@RUN@) · [SHA-256 一覧](https://github.com/siroio/vcat/releases/download/v@VERSION@/SHA256SUMS.txt)

### 依存ライブラリ

[FFmpeg](https://ffmpeg.org/) の共有ライブラリを [LGPL 2.1 以降](https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html) の条件で使用しています。[対応するメディアライブラリのソースとビルド手順](https://github.com/siroio/vcat/releases/download/v@VERSION@/vcat-@VERSION@-media-sources.tar)も配布しています。再生に必要なファイルは上のインストーラーに含まれます。
