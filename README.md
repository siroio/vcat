# vcat

Windows 用の動画プレイヤー。Rust と GPUI で操作画面を作り、FFmpeg のライブラリを直接呼び出す。D3D11VA 対応の動画は GPU 上で色変換・表示し、非対応の動画は CPU でデコードする。コマ送り・コマ戻し、連続再生、倍速、音声と字幕の切り替えを GUI と CLI の両方から操作できる。

## 起動する

```powershell
.\target\release\vcat.exe
.\target\release\vcat.exe -- 'C:\動画\第2話.mp4'
.\target\release\vcat.exe -- 'C:\動画'
```

引数なしで起動したら、動画かフォルダをドロップする。単体ファイルを開くと、同じフォルダの再生リストをバックグラウンドで作る。フォルダ指定なら直下の動画を「第1話、第2話、第10話」の順に並べ、先頭から再生する。サブフォルダには入らない。

| 操作 | キー・マウス |
| --- | --- |
| 再生・一時停止 | Space、映像のクリック |
| 1コマ戻す・進める | ← / → または `,` / `.`。自動で一時停止し、長押しで連続移動 |
| 指定時刻へ移動 | 時間目盛りをクリック。ドラッグ中は時刻を確認し、離すと移動 |
| 前・次の動画 | P / N |
| 0.25倍ずつ減速・加速、等速に戻す | `[` / `]` または倍率表示の上でホイール。等速に戻すには `0` |
| 音量・ミュート | ↑ / ↓、ホイール、音量フェーダーのドラッグ。ミュートは M |
| 音声・字幕トラックを切り替える | A / S |
| ファイル・フォルダを開く | Ctrl+O / Ctrl+Shift+O |
| 現在のキー割り当てを確認 | F1 |
| 設定を開く・閉じる | F2 または Ctrl+, |
| 全画面切り替え | F。Esc で設定を閉じ、設定が閉じていれば全画面を解除 |

再生バーの左に現在時刻とコマ番号、右に左右チャンネルの音量調整後のピークを表示する。幅を狭めると表示項目を減らし、コマ送り・コマ戻しと再生ボタンを残す。全画面で再生中は、操作部からポインターを離して約2.3秒経つと再生バーが隠れる。

## 視聴中に調整する

**F2** で独立した設定ウィンドウを開く。Tab / Shift+Tab または ↓ / ↑ で項目を切り替え、長いページではホイールや PageDown / PageUp でスクロールする。変更はその場で試せる。次回も使うには「設定を保存」、Ctrl+S または `vcat ctl save-settings` を使う。保存時には TOML のコメント、キー割り当て、プラグイン指定を保持する。

| 設定ページ | できること |
| --- | --- |
| 再生 | 音程を保った0.25～4.00倍再生、自動再生、自動送り、リピート、前回位置からの再開 |
| 映像 | 直前のコマを保持するメモリ上限、GPU 使用量の確認、HDR 出力の設定。デコーダーの変更は次に動画を開いたときに反映 |
| 音声 | トラック、音量、ミュート、音声の遅延 |
| 字幕 | 内蔵・外付け字幕の選択と追加、表示時刻、文字サイズ |
| キー操作 | 現在の割り当ての確認。変更は `config.toml` の `[keybinds]` で行う |

字幕は映像の下にテキストで表示する。`第2話.mkv` と同じ場所の `第2話.srt` や `第2話.ja.vtt` を自動で検出する。外付け字幕は UTF-8 の SRT、WebVTT、ASS、SSA に対応し、上限は1ファイル4 MiB。音声と字幕の遅延は正の値で遅く、負の値で早くなる。

HDR 映像（PQ・HLG）は既定で SDR に変換する。Windows で HDR が有効な対応画面では、映像設定で「対応画面で HDR10 出力」を有効にすると、10ビット PQ・BT.2020 の映像で HDR10 出力を試す。実際の出力は映像設定か `vcat ctl get output` で確認できる。

## CLI から操作する

`target\release` を PATH に追加した場合、別の端末で次のように操作できる。起動中に別のファイルを指定すると、同じプレイヤーで開く。

```powershell
vcat ctl pause
vcat ctl frame-step -1
vcat ctl get frame
vcat ctl seek 12.50
vcat ctl speed 1.25
vcat ctl settings subtitle
vcat ctl status
```

コマ番号は先頭が1。途中にシークして正確な通し番号が分からないときは、画面に「—」、`status` に `frame=?` が表示される。`get frame` はその場合に非ゼロで終了する。`get position` は表示中の映像の時刻を秒で返す。[全コマンド、複数起動、Neovim・Emacs・Yazi の設定例](docs/CLI.md)

## 設定と Lua

設定は [config.toml の例](examples/config.toml) を参考に `%APPDATA%\vcat\config.toml` に置く。省略時は既定値で起動する。`VCAT_CONFIG` で別の TOML を指定できる。設定とスクリプトは次回の起動時に読み込む。

**再生位置の記録は既定でオン。** 一時停止、動画の切り替え、終了時にファイルパスと位置などを設定と同じ場所の `config.positions.toml` に平文で最大200件記録する。記録を止めるには `playback.resume = false` にする。最後まで再生するとその動画の記録を削除する。手動で開き直すときに復元し、自動送りでは先頭から再生する。

- `playback.repeat` は `"off"`、`"one"`、`"all"`。1本のリピートは `auto_next` より優先する。リスト末尾から先頭に戻るには `auto_next = true` と `repeat = "all"` を指定する。
- `video.hwdec = "no"` で CPU デコードを選べる。この場合も表示には D3D11 を使用する。
- `cache.frame_limit_mib` は表示中の1枚を除く GPU 履歴の予算。通常再生では直前の2枚を目安にする。0 なら履歴を保持せず、戻るたびに再デコードする。デコーダーの参照面、表示バッファ、再利用枠1枚などは別枠。
- `frame.step_rate` と `frame.backstep_rate` は長押し中の上限の目安。実際の速度は OS のキーリピートとデコード時間にも依存する。

[review.lua](examples/review.lua) を設定ファイルと同じ場所の `plugins\review.lua` にコピーし、次の内容を既存の各節に反映すると、B で再生位置を記録し J で戻れる。CLI でも `vcat ctl plugin mark` と `vcat ctl plugin jump` が使える。

```toml
[plugins]
enabled = ["review"]

[keybinds]
b = "plugin mark"
j = "plugin jump"
```

スクリプトは `commands` と `events` のテーブルを返す。各関数の引数には `file`、`frame`（未確定なら nil）、`position`、`duration`、`playing`、`index`、`count`、`speed`、`audio_track`、`subtitle`、`subtitle_text`、`hdr` が入る。コマンドは実行する組み込み操作の文字列か nil を返す。`quit` と他のプラグイン呼び出しは不可。イベントは `open`、`play`、`pause`、`step`、`seek`、`eof` を通知する。

指定されたプラグインごとに Lua 5.4 を初期化する。未使用時は VM を作らない。メモリ上限は各8 MiB。長いループを抑えるため、2,000命令ごとに10 ms の目安を超えたか確認する。信頼できるローカルスクリプトのみを有効にする。

## ソースからビルドする

Windows x64、Rust stable の MSVC 版、Visual Studio の C++ ビルドツール、Windows SDK（`fxc.exe` を含む）を使用する。確認環境は Rust 1.101.0。プロジェクトでツールチェインは固定していない。

[FFmpeg-Builds のリリース](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases) から `ffmpeg-master-latest-win64-lgpl-shared.zip` 相当の共有 SDK を展開し、`bin`・`lib`・`include` の親を `FFMPEG_DIR` に指定する。`.local\ffmpeg-master-latest-win64-lgpl-shared` に置いた場合は自動検出する。確認した FFmpeg は `N-130976-g4bb3912254-20261227`。

```powershell
$env:FFMPEG_DIR = 'C:\sdk\ffmpeg-master-latest-win64-lgpl-shared'
.\build.ps1 -Test
```

`build.ps1` は Release ビルドと実行用 DLL 6本（avformat、avcodec、avfilter、avutil、swscale、swresample）の配置を行う。`-DebugBuild` で Debug に切り替わる。`-Test` は追加で通常のテストを実行する。SDK とコンパイル済みバイナリは Git 管理外。

GPU の実機テストと GUI を起動する結合テストは明示的に実行する。結合テストは一時ファイルを生成し、専用の `VCAT_INSTANCE` で CLI と画面の接続を確認する。

```powershell
$env:PATH = "$env:FFMPEG_DIR\bin;$env:PATH"
cargo test --workspace --locked -- --include-ignored
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

## 現時点の制約

シーク可能なローカル動画が対象。時刻索引がない入力では先頭からの再デコードが必要になる。画像字幕、ASS の装飾・配置、GPU デバイス喪失時の自動復旧は未対応。HDR10 は出力バッファと SDR への自動切り替えを検証済みで、HDR 対応モニターでの目視確認は未実施。[設計と GPU 描画4方式の比較](DESIGN.md) に方式の選定理由と未決事項をまとめている。
