# Windows で vcat を外部から操作する

各ツールから `vcat.exe` が `PATH` で見つかることを前提とする。PowerShell で動画を開くには、ファイルかフォルダを1つ指定する。起動中の vcat があればそこに渡し、なければ起動する。`--` の後ろは常にパスとして扱う。

```powershell
vcat.exe -- 'C:\動画 1\第2話.mkv'
```

## 起動中のプレイヤーを操作する

同じ Windows ユーザーの別のターミナルで `vcat.exe ctl` に次の引数を続ける。起動していなければエラーになる。

| 引数 | 動作 |
| --- | --- |
| `open 'C:\動画 1'` | ファイルかフォルダを開く。フォルダは直下の動画を自然順で再生 |
| `play` / `pause` / `toggle` | 再生、一時停止、切り替え |
| `speed 1.25` / `speed-up` / `speed-down` | 0.25～4.00倍を小数点以下2桁まで指定。増減は0.25倍ずつ。`speed 1` で等速 |
| `volume 50` | vcat の音量を 0～100 の整数で指定。既定値は 100 |
| `volume-up` / `volume-down` | 音量を5ずつ増減。既定キーは ↑ / ↓ |
| `mute` | ミュートのオン・オフを切り替え。既定キーは M |
| `repeat off` / `repeat one` / `repeat all` | 繰り返しなし、現在の動画を繰り返す、再生リスト全体を繰り返す |
| `frame-step -1` / `frame-step 1` | 1コマ戻す、進める。符号付きで1～1000コマを指定できる |
| `seek 12.5` | 先頭から12.5秒に移動。小数点以下は6桁まで |
| `prev` / `next` | 前後のファイルに移動 |
| `status` / `get frame` | `名前=値` の一覧、または指定した値だけを取得 |
| `plugin NAME` | 有効な Lua プラグインが登録したコマンドを呼び出す |
| `quit` | プレイヤーを終了 |

### 音声と字幕を切り替える

音量とミュートは vcat のみに適用される。音声と字幕はそれぞれ `auto` で自動選択、`off` で無効、1始まりの番号で個別に選択できる。

| 引数 | 動作 |
| --- | --- |
| `audio-track auto` / `audio-track off` / `audio-track 2` | 音声トラックを選ぶ |
| `subtitle auto` / `subtitle off` / `subtitle 1` | 内蔵または外付けのテキスト字幕を選ぶ |
| `audio-next` / `subtitle-next` | 対象の次のトラックへ移る。末尾の次はオフ、その次は1番 |
| `subtitle-add PATH` | 外付け字幕を追加して表示する |
| `audio-delay -100` / `subtitle-delay 200` | 音声または字幕のずれを整数ミリ秒で指定（−600000～600000）。正で遅らせ、負で早める |
| `subtitle-size 28` | 字幕の文字サイズを12～64 px で指定 |

動画と同じフォルダにある同名・言語付きの SRT、WebVTT、ASS/SSA 字幕（例 `第2話.srt`、`第2話.ja.vtt`）は自動で見つかる。別の場所にある字幕はパスを指定する。

```powershell
vcat.exe ctl speed 1.25
vcat.exe ctl get audio-tracks
vcat.exe ctl audio-track 2    # 一覧に2番がある場合
vcat.exe ctl subtitle-add 'C:\字幕 1\日本語.srt'
vcat.exe ctl subtitle-delay 200
vcat.exe ctl get subtitle-text
```

### 再生履歴と設定を保存する

| 引数 | 動作 |
| --- | --- |
| `autoplay on` / `autoplay off` | 手動で動画を開いたときに再生を始めるかを指定 |
| `auto-next on` / `auto-next off` | 動画の末尾で次のファイルに自動で移るかを指定 |
| `resume on` / `resume off` | 再生位置を記録し、手動で開き直したときに続きから再生するかを指定 |
| `save-settings` | 現在の再生・音声・字幕・映像・キャッシュ設定を TOML に保存 |
| `settings playback` / `settings video` / `settings audio` / `settings subtitle` / `settings keys` | 設定ウィンドウで再生・映像・音声・字幕・キー操作の各ページを開く。引数を省略すると再生設定を開き、`settings off` で閉じる |

`resume` は既定でオン。一時停止、ファイル切り替え、終了時などに再生位置を自動で記録し、最後まで再生した動画の位置は消去する。設定の変更を次回の起動にも反映するには `save-settings` を実行する。

既定の保存先は設定が `%APPDATA%\vcat\config.toml`、履歴が同じフォルダの `config.positions.toml`（最大200件）。プレイヤー起動時に `VCAT_CONFIG` で既存の設定ファイルを指定すると、その拡張子を `.positions.toml` に置き換えたファイルに履歴を記録する。

たとえば、動画を開き直したときに前回の位置で一時停止しておくには次のようにする。

```powershell
vcat.exe ctl resume on
vcat.exe ctl autoplay off
vcat.exe ctl save-settings
```

### ハードウェアデコードとメモリ使用量を調整する

| 引数 | 動作 |
| --- | --- |
| `hwdec auto` / `hwdec no` | 次に動画を開くときから反映。`auto` は D3D11VA を試して利用できなければ CPU に切り替える。`no` は最初から CPU を使う |
| `tone-mapping auto` / `tone-mapping off` | PQ・HLG の HDR 映像を SDR 向けにトーンマッピングするかを指定 |
| `native-hdr on` / `native-hdr off` | 対応ディスプレイで10ビット PQ・BT.2020 映像の HDR10 出力を試す。既定はオフ |
| `cache-limit 64` | 現在のコマを除くフレームキャッシュの上限を MiB 単位で変更。既定は128、0で追加キャッシュを無効化。GPU メモリの余裕に応じて実際の上限は下がる |

```powershell
vcat.exe ctl hwdec auto
vcat.exe ctl tone-mapping auto
vcat.exe ctl cache-limit 64
vcat.exe ctl open 'C:\動画 1\第2話.mkv'
vcat.exe ctl get decoder
vcat.exe ctl get hdr
vcat.exe ctl get gpu-bytes
```

### 状態を取得する

`vcat.exe ctl get 名前` で値だけを取得する。真偽値は `true` / `false`。`status` にはトラック一覧と字幕本文は含まれない。

| 名前 | 戻り値 |
| --- | --- |
| `file` / `state` / `error` | ファイルパス、再生状態（`idle` / `playing` / `paused`）、エラーメッセージ |
| `position` / `duration` / `resolution` | 現在位置と長さ（秒）、解像度 |
| `frame` / `index` / `count` | コマ番号と再生リスト内の番号（1始まり）、ファイル数 |
| `speed` / `repeat` | 再生倍率（例 `1.25`）、繰り返し設定（`off` / `one` / `all`） |
| `autoplay` / `auto-next` / `resume` | 自動再生、自動送り、再生位置の記録と復元の有効・無効 |
| `audio` / `volume` / `muted` | 音声出力の有効・無効、音量、ミュート状態 |
| `audio-tracks` / `subtitle-tracks` | トラック一覧。1行ごとに番号と名前をタブで区切る |
| `audio-track` / `subtitle` | 選択中の番号。未選択は `0` |
| `audio-delay` / `subtitle-delay` | 音声と字幕の遅延（ミリ秒） |
| `subtitle-size` / `subtitle-text` | 字幕サイズ（px）、現在の字幕本文（改行を含む） |
| `hwdec` / `decoder` | 設定（`auto` / `no`）、使用中のデコーダー（`d3d11va` / `cpu`） |
| `hdr` / `tone-mapping` | 入力映像の種別（`pq` / `hlg` / `sdr`、表示前は `none`）、変換設定（`auto` / `off`） |
| `native-hdr` / `output` | HDR10 出力の設定値（真偽値）と実際の出力形式（`hdr10` / `sdr`） |
| `cache-limit` / `cache-bytes` | フレームキャッシュの設定上限（MiB）、使用量（バイト） |
| `cache-hits` / `refills` | キャッシュのヒット回数、再読み込み回数 |
| `gpu-bytes` / `gpu-budget` | GPU メモリの使用量と予算（バイト） |

シーク後などでコマ番号が未確定なら `status` は `frame=?` を返す。`get frame` は標準エラーに理由を出して失敗するため、スクリプトでは[終了コード](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_automatic_variables#lastexitcode)を確認する。

```powershell
$frame = vcat.exe ctl get frame
if ($LASTEXITCODE -eq 0) { $frame }
```

### 普段の再生とテストを分ける

プレイヤーの起動前と `ctl` の実行前に、両方の PowerShell で[環境変数](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_environment_variables)を `$env:VCAT_INSTANCE = 'review_1'` と設定する。同じ名前のプレイヤーだけが操作対象になる。名前は ASCII 英数字・`_`・`-` の1～40文字で、大文字と小文字を区別する。不正な名前では接続を拒否する。`Remove-Item Env:VCAT_INSTANCE` で未設定に戻すと、以後のコマンドは通常の接続先を使う。

## 他のツールから開く

以下は各ツール専用の例。vcat の `config.toml` には記入しない。

### Neovim

コマンドラインで [`vim.system()`](https://neovim.io/doc/user/lua/#vim.system()) に引数の配列を渡す。`[[…]]` 内のバックスラッシュはそのまま使える。

```vim
:lua vim.system({ "vcat.exe", "--", [[C:\動画 1\第2話.mkv]] }, { detach = true })
```

### Emacs

`M-:` で次の式を評価する。[`start-process`](https://www.gnu.org/s/emacs/manual/pdf/elisp.pdf#page=1170) の引数を分け、[空白の引用処理](https://www.gnu.org/software/emacs/manual/pdf/emacs.pdf#page=682)を有効にする。Windows 版の[プロセス起動処理](https://github.com/emacs-mirror/emacs/blob/master/src/w32proc.c#L2082)に合わせ、日本語を表現できるシステムロケールを前提とする。

```elisp
(let ((w32-quote-process-args t)
      (coding-system-for-write locale-coding-system))
  (start-process "vcat" nil "vcat.exe" "--" "C:/動画 1/第2話.mkv"))
```

### Yazi

[Windows の設定ファイル](https://yazi-rs.github.io/docs/configuration/overview/) `%APPDATA%\yazi\config\yazi.toml` に追加する。既存の節があれば中身を統合する。[`%s1`](https://yazi-rs.github.io/docs/configuration/yazi/#opener) で選択した先頭の1件を渡し、[動画の優先ルール](https://yazi-rs.github.io/docs/configuration/yazi/#open)に登録する。

```toml
[opener]
vcat = [{ run = "vcat.exe -- %s1", orphan = true, for = "windows" }]

[open]
prepend_rules = [{ mime = "video/*", use = "vcat" }]
```

**確認範囲**　Neovim 0.10.3 の `vim.system()` から日本語と空白を含む動画パスを渡し、起動済みの vcat がその動画を開いたことを確認した。Emacs と Yazi は実機未検証。
