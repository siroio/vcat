# vcat を外部から操作する

[配布版のインストール先と PATH の設定](INSTALL.md) を確認し、`vcat --version` でバージョンを表示できる。設定ファイルの読み込みやプレイヤーの起動は行わない。

Windows でコマンドの完了を待つ場合や終了コードを取得する場合は `vcat.com` を使う。通常は `vcat` で同じコマンドが選ばれる。動画の関連付けには `vcat.exe` を使う。

Windows と [Apple Silicon Mac](MACOS.md) のどちらも `vcat` が PATH にあることを前提とする。コマンドと引数は共通。PowerShell の例を Mac で使う場合はパスを置き換える。

```sh
vcat -- "$HOME/Movies/第2話.mkv" &
# ウィンドウが開いたら
vcat ctl frame-step -1
vcat ctl get decoder
```

動画やフォルダを指定すると、起動中の vcat があればそこに渡し、なければ新しく起動する。

引数なしの `vcat` は、同じ名前のプレイヤーがあればそのウィンドウを前に出す。最小化した窓や呼び出し元が非表示にした窓も表示する。再生位置や一時停止状態は変えない。起動中のプレイヤーがなければ空のウィンドウを開く。[Windows が前面への切り替えを制限した場合](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow)はタスクバーで知らせる。

```powershell
vcat.exe -- 'C:\動画 1\第2話.mkv'
```

## アップデート

`vcat update --check` は GitHub 上の新しいバージョンと配布 URL を表示する。`vcat update --download` は新しい版がある場合だけ取得し、サイズと SHA-256 を検証して保存先を表示する。どちらも起動中のプレイヤーは不要。インストーラーは実行しない。安定版だけを確認するには `updates.include_prereleases = false` を保存する。詳しくは[更新手順](INSTALL.md)を参照。

## 起動中のプレイヤーを操作する

同じユーザーの別のターミナルで `vcat ctl` に次の引数を続ける。起動していなければエラーになる。

| 引数 | 動作 |
| --- | --- |
| `open 'C:\動画 1'` | ファイルかフォルダを開く。フォルダは直下の動画を自然順で再生 |
| `activate` | 起動中のウィンドウを前に出す。最小化・非表示なら復元する。起動していなければエラー |
| `play` / `pause` / `toggle` | 再生、一時停止、切り替え |
| `speed 1.25` / `speed-up` / `speed-down` | 0.25～4.00倍を小数点以下2桁まで指定。変更幅の初期値は0.25倍。 `speed 1` で等速 |
| `volume 50` | 音量を 0～100 の整数で指定。初期値は 30。終了時に音量とミュートを記憶 |
| `volume-up` / `volume-down` | 既定で5ずつ増減。既定キーは ↑ / ↓ |
| `mute` | ミュートのオン・オフを切り替え。既定キーは M |
| `repeat off` / `repeat one` / `repeat all` | 繰り返しなし、現在の動画を繰り返す、再生リスト全体を繰り返す |
| `frame-step -1` / `frame-step 1` | 1コマ戻す、進める。符号付きで1～1000コマを指定できる。複数コマの指定では到着したコマだけを表示する |
| `rewind on` / `rewind off` | 連続逆送りを開始・停止。即座に1コマ戻り、通常は約0.5秒後から指定速度を目標に戻る。履歴が少なく先読みが遅れている場合、開始目安は最長1秒。直前のコマの復元が間に合わない場合はさらに待つ。停止位置で一時停止 |
| `step-rate 24` | キー長押しのコマ送りを毎秒24コマまでに制限。1～1000の整数、既定30 |
| `backstep-rate 24` | 連続逆送りを毎秒24コマに設定する。1～1000の整数、既定30。`save-settings` で保存 |
| `frame-seek 150` | 先頭を1とした150コマ目へ移動し一時停止。表示順の照合と移動を待って終了 |
| `seek 12.5` | 先頭から12.5秒に移動。小数点以下は6桁まで |
| `seek-forward` / `seek-backward` | 指定秒数を進む・戻る。既定は5秒、Shift+→ / Shift+← |
| `set playback.seek_seconds 10` / `get playback.seek_seconds` | 移動幅を10秒に変更・現在値を取得 |
| `prev` / `next` | 前後のファイルに移動 |
| `status` / `get frame` | `名前=値` の一覧、または指定した値だけを取得 |
| `plugin NAME [TEXT]` | 有効な Lua コマンドを実行する。名前以降は1つの文字列として渡す |
| `plugins reload` | 現在有効なスクリプトを再読み込みし、登録コマンド名を返す。失敗時は直前の状態を維持 |
| `get plugins` / `plugins enable step` / `plugins disable step` | 有効な Lua の一覧・有効化・無効化 |
| `plugins set step frames 6` / `plugins reset step frames` | [プラグインの個別設定](LUA.md)を変更・初期化。保存は `save-settings` |
| `quit` | プレイヤーを終了 |

連続逆送りには `vcat ctl rewind on` を1回送る。繰り返しても追加のコマは進まない。停止には `vcat ctl rewind off` を使う。先頭に着くか、再生・シーク・設定変更などの操作を受け付けると連続逆送りを終了する。`get` と `status` では停止しない。コマの間引きを避けるため、処理が間に合わなければ実際の速度は下がる。

### コマを比較して保存する

次の例では150コマ目を左に固定し、右に151コマ目を表示する。最後のコマを超える指定などで失敗した場合は、古い画像を保存しないよう終了コードを確認する。

```powershell
vcat ctl frame-seek 150
if ($LASTEXITCODE -ne 0) { throw '指定コマへ移動できません' }
vcat ctl compare pin
vcat ctl frame-step 1
vcat ctl zoom 200
vcat ctl snapshot
```

| 引数 | 動作 |
| --- | --- |
| `compare pin` / `compare 35` | 現在のコマを固定し、左半分に表示。数値は基準コマの表示割合（0～100%） |
| `compare open PATH` | 参照動画を左側に表示。時刻に合わせて同期し、音声はメインの動画だけを再生 |
| `compare offset -2` | 参照側を実際のコマ順で2コマ戻す。−1000～1000の整数で指定。正で進め、0で解除 |
| `compare diff` / `compare diff 4` / `compare diff 16` | RGB 絶対差をそのまま、4倍、16倍で表示。白を超えた成分は切り詰める。固定コマと同期動画の両方で使える |
| `compare wipe` | 左右50%ずつの比較に戻す |
| `compare off` / `compare toggle` / `compare clear` | 比較を隠す、表示を切り替える、参照とデコーダーを解放する。隠している間は参照動画の更新を停止 |
| `zoom 200` / `zoom in` / `zoom out` / `zoom fit` | 100～800% の整数で指定。増減は25ポイント。全体表示に戻すと位置も中央に戻る |
| `pan -25 40` | 拡大時の横と縦の位置。各軸 −100～100、中央は `0 0` |
| `snapshot` / `snapshot 'C:\画像\確認.png'` | 元の画素数で PNG を保存しパスを返す。既存ファイルの上書きはしない。省略時は動画の隣の `vcat-frames` に自動採番し、別の窓と重なれば空いている次の番号で保存 |
| `copy-frame` | 現在のコマをクリップボードに画像としてコピー |

保存・コピーするのは現在のコマの SDR 画像。字幕、比較用の基準コマ、拡大やパンの効果は含まない。比較には1コマ分以上の履歴予算が必要。HDR10・EDR 出力中は比較を使えない。

```powershell
vcat ctl compare open 'C:\素材\第2版 1080p.mkv'
if ($LASTEXITCODE -ne 0) { throw '参照動画を開けません' }
vcat ctl compare offset -2
vcat ctl compare diff
vcat ctl get reference
vcat ctl compare clear
```

同期の基準はメインの表示時刻。参照側でその時刻に表示されるコマを選び、時刻が同じコマが並ぶ場合は同時刻内の順序も照合する。そこから補正分だけ進めるか戻す。範囲外では先頭または末尾のコマを保持する。

### 区間と目印を操作する

| 引数 | 動作 |
| --- | --- |
| `loop a` / `loop b` | 現在のコマの時刻を A / B に設定。B を設定すると A 以上 B 未満を繰り返す。A 未設定時は先頭から |
| `loop 1.25 3.5` | 秒で両端を指定して区間リピートを有効にする。再生開始は `play` |
| `loop on` / `loop off` / `loop toggle` / `loop clear` | 有効、無効、切替、両端の消去 |
| `mark` / `mark 'カットの始点'` | 現在のコマにマーカーを追加。既存のコマに名前を指定すると改名。名前は1行、100文字以内 |
| `mark-go 2` / `mark-remove 2` | 表示順で2番のマーカーへ移動、または削除 |
| `mark-prev` / `mark-next` | 前・次のマーカーへ移動 |
| `chapter 2` / `chapter-prev` / `chapter-next` | 指定した章・前の章・次の章の開始位置へ移動 |

マーカーは動画別に設定ファイルの拡張子を `.markers.toml` に置き換えたファイルに保存する。動画を切り替えると A–B、比較、ズームは解除される。

### 再生リストを操作する

| 引数 | 動作 |
| --- | --- |
| `panel list` / `panel review` / `panel off` | 再生リスト、レビューを表示、またはパネルを閉じる |
| `playlist-select 3` | 現在のリストで3番の動画を開く |
| `playlist-move 3 1` | 3番の項目を先頭へ移動 |
| `playlist-remove 3` | 一覧から外す。再生対象の動画は除外不可。ディスク上のファイルには影響しない |
| `playlist-sort` / `playlist-reverse` | ファイル名の自然順に戻す、または現在の並びを反転 |

番号はすべて1始まり。一覧を編集した後は `get playlist` で新しい番号を確認できる。

### 音声と字幕を切り替える

音量とミュートは vcat のみに適用される。音声と字幕はそれぞれ `auto` で自動選択、`off` で無効、1始まりの番号で個別に選択できる。

| 引数 | 動作 |
| --- | --- |
| `audio-device default` / `audio-device ID` | システム既定の出力、または `get audio-devices` が返す ID に切り替える。設定の保存先は `audio.device` |
| `audio-layout stereo` / `5.1` / `7.1` / `native` | レートが自動のとき、先頭3種類は48 kHz。native は Windows の共有ミックス、Mac の出力デバイスの形式に合わせる。TOML は `audio.layout` |
| `audio-track auto` / `audio-track off` / `audio-track 2` | 音声トラックを選ぶ |
| `subtitle auto` / `subtitle off` / `subtitle 1` | 内蔵または外付けの字幕を選ぶ |
| `audio-next` / `subtitle-next` | 対象の次のトラックへ移る。末尾の次はオフ、その次は1番 |
| `subtitle-add PATH` | 外付け字幕を追加して表示する |
| `audio-delay -100` / `subtitle-delay 200` | 音声または字幕のずれを整数ミリ秒で指定（−600000～600000）。正で遅らせ、負で早める |
| `subtitle-size 28` | 下欄の字幕の文字サイズを12～64 px で指定 |

動画と同じフォルダにある同名・言語付きの字幕を自動検出する。SRT・WebVTT は下欄、ASS・SSA と画像字幕は映像上に表示する。PGS は `.sup`、VobSub は同名の `.idx` と `.sub` を揃え、`.idx` を指定する。

```powershell
vcat ctl speed 1.25
vcat ctl get audio-tracks
vcat ctl audio-track 2    # 一覧に2番がある場合
vcat ctl subtitle-add 'C:\字幕 1\日本語.srt'
vcat ctl subtitle-delay 200
vcat ctl get subtitle-text
```

### 再生履歴と設定を保存する

| 引数 | 動作 |
| --- | --- |
| `autoplay on` / `autoplay off` | 手動で動画を開いたときに再生を始めるかを指定 |
| `auto-next on` / `auto-next off` | 自動送りのオン・オフ。オンならフォルダの先頭や自動送りで読み込めないファイルを最大1周まで飛ばす |
| `resume on` / `resume off` | 再生位置を記録し、手動で開き直したときに続きから再生するかを指定 |
| `save-settings` | 選択中のプロファイルに各種設定を保存。プラグイン設定はプロファイル共通 |
| `bind Ctrl+J frame-step -12` / `unbind Ctrl+J` | キーの割り当て・解除。既定の割り当ても変更できる |
| `mouse-bind middle fullscreen` / `mouse-unbind middle` | マウスの割り当て・解除。ホイール、前後ボタンや修飾キーも使用可 |
| `profile-save 編集` | 現在の設定を「編集」として保存して選択。使用中の名前は上書き、ほかの既存名は拒否 |
| `profile 編集` / `profile default` | 保存済みの設定へ切り替え、選択を記録する。未保存の変更は破棄 |
| `profile-delete 編集` | 選択中の設定と標準設定を除く、指定したプロファイルを削除 |
| `settings PAGE` | `playback`、`video`、`audio`、`decoders`、`mixer`、`subtitle`、`interface`、`keys`、`plugins`、`profiles`、`updates` のいずれかを開く。省略時は再生設定。`settings off` で閉じる |

`set SECTION.KEY VALUE` は次の項目をその場で変更し、`get SECTION.KEY` で値を取得できる。真偽値は `on` / `off`、TOML には `true` / `false` を使う。保存は `save-settings`。初期値と単位は[設定例](../examples/config.toml)を参照。

| 節 | 設定名 |
| --- | --- |
| `video` | `threads`（0 で自動、1～32）、`decoders.形式名`（`auto`、`gpu`、`cpu` または実装名） |
| `audio` | `decoders.形式名`（`auto` または実装名）、`sample_rate`、`buffer_ms`、`stereo`、`balance`、`preamp_db`、`bass_db`、`mid_db`、`treble_db`、`remember_volume`、`unmute_on_adjust`、`volume_step` |
| `playback` | `seek_seconds`、`speed_step` |
| `subtitle` | `lines`、`color` |
| `interface` | `preview`、`preview_delay_ms`、`hide_after_ms`、`full_path`、`window_width`（次回起動時） |
| `updates` | `include_prereleases` |

[`vcat ctl get decoders` で確認できる候補とミキサーの操作例](DECODERS.md)。たとえば `vcat ctl set video.decoders.h264 cpu` で H.264 のみ CPU 処理にし、`vcat ctl set video.decoders.h264 auto` で既定に戻す。

`resume` は既定でオフ。有効なときは一時停止、ファイル切り替え、終了時などに再生位置を自動で記録し、最後まで再生した動画の位置は消去する。設定の変更を次回の起動にも反映するには `save-settings` を実行する。コマ番号の照合結果は必要な範囲だけ `config.frame-index` に保存し、開き直す際に再利用する。`resume off` で索引の読み書きも停止する。

割り当ては即時に反映される。次回も使う場合は `save-settings` を実行する。単独の組み込み操作に加え、`open-file`、`open-folder`、`fullscreen`、`toggle-settings`、`toggle-list`、`toggle-review`、`search`、`go-to-frame` を割り当てられる。左ボタンには `drag-pan` と `drag-split` も指定できる。

設定の既定の保存先は Windows が `%APPDATA%\vcat\config.toml`、Mac が `~/Library/Application Support/vcat/config.toml`。履歴は同じフォルダの `config.positions.toml`（最大200件）。プレイヤー起動時に `VCAT_CONFIG` で既存の設定ファイルを指定すると、その拡張子を `.positions.toml` に置き換えたファイルに履歴を記録する。

たとえば、動画を開き直したときに前回の位置で一時停止しておくには次のようにする。

```powershell
vcat ctl resume on
vcat ctl autoplay off
vcat ctl save-settings
```

### ハードウェアデコードとメモリ使用量を調整する

| 引数 | 動作 |
| --- | --- |
| `hwdec auto` / `hwdec no` | 個別指定のない映像に即時反映。`auto` は D3D11VA または VideoToolbox を試して利用できなければ CPU に切り替える。`no` は最初から CPU を使う |
| `tone-mapping auto` / `tone-mapping off` | PQ・HLG の HDR 映像を SDR 向けにトーンマッピングするかを指定 |
| `native-hdr on` / `native-hdr off` | 対応ディスプレイで10ビット PQ・BT.2020 映像の HDR10（Windows）または EDR（Mac）出力を試す。既定はオフ |
| `cache-limit 64` | 現在のコマを除くフレームキャッシュの上限を MiB 単位で変更。既定は128、0で追加キャッシュを無効化。GPU メモリの余裕に応じて実際の上限は下がる |

```powershell
vcat ctl hwdec auto
vcat ctl tone-mapping auto
vcat ctl cache-limit 64
vcat ctl open 'C:\動画 1\第2話.mkv'
vcat ctl get decoder
vcat ctl get hdr
vcat ctl get gpu-bytes
```

### 状態を取得する

`vcat ctl get 名前` で値だけを取得する。真偽値は `true` / `false`。`status` にはトラック一覧と字幕本文は含まれない。

| 名前 | 戻り値 |
| --- | --- |
| `file` / `state` / `error` | ファイルパス、再生状態（`idle` / `playing` / `paused`）、エラーメッセージ |
| `position` / `duration` / `resolution` | 現在位置と長さ（秒）、解像度 |
| `frame` / `index` / `count` | コマ番号と再生リスト内の番号（1始まり）、ファイル数 |
| `indexing` / `indexed-frames` / `pending-frame` | 追加索引の作成中か、照合したコマ数、移動待ちのコマ番号（なしは `0`） |
| `playlist` | 番号とファイルパスをタブで区切った一覧 |
| `skipped` | 直近のファイル切替で自動的に飛ばしたファイル数 |
| `profile` / `profiles` | 現在のプロファイル名、保存されている名前の一覧 |
| `keybinds` / `mouse` | 入力名と割り当てをタブで区切った一覧 |
| `plugin-commands` | 現在使える [Lua コマンド](LUA.md) の一覧 |
| `markers` / `chapters` | 番号、秒、名前をタブで区切った一覧 |
| `loop` / `loop-a` / `loop-b` | 区間リピートの有効・無効、両端の秒数。未設定の時刻は空 |
| `zoom` / `pan` | 拡大率（%）、横と縦の位置を空白で区切った値 |
| `reference` / `reference-frame` / `reference-bytes` | 基準コマの秒数、コマ番号、確保した予算（バイト）。未確定の番号は空 |
| `compare` | 左側の割合（%）、差分なら `diff`、非表示なら `off` |
| `compare-file` / `compare-offset` / `compare-mode` | 参照動画のパス、補正コマ数、表示方法（`wipe` / `diff` / `off`） |
| `compare-gain` | 差分を表示しているときは `1` / `4` / `16`、それ以外は `0` |
| `speed` / `repeat` | 再生倍率（例 `1.25`）、繰り返し設定（`off` / `one` / `all`） |
| `autoplay` / `auto-next` / `resume` | 自動再生、自動送り、再生位置の記録と復元の有効・無効 |
| `audio` / `volume` / `muted` | 音声出力の有効・無効、音量、ミュート状態 |
| `audio-devices` / `audio-device` | 利用可能な出力の ID と名前をタブで区切った一覧、設定中の ID または `default` |
| `audio-layout` / `audio-channels` / `audio-rate` | 選択した形式、WASAPI または Core Audio に渡すチャンネル数とサンプルレート（Hz）。出力停止時は数値が0 |
| `audio-tracks` / `subtitle-tracks` | トラック一覧。1行ごとに番号と名前をタブで区切る |
| `audio-track` / `subtitle` | 選択中の番号。未選択は `0` |
| `audio-delay` / `subtitle-delay` | 音声と字幕の遅延（ミリ秒） |
| `subtitle-size` / `subtitle-text` | 下欄の文字サイズ（px）、現在の字幕本文（改行を含む）。ASS は本文のみ、画像字幕は空 |
| `hwdec` / `decoder` | 設定（`auto` / `no`）、使用中のデコーダー（`d3d11va` / `videotoolbox` / `cpu`） |
| `decoders` | 形式ごとの設定キーと選べる指定値の一覧。1形式1行、タブ区切り |
| `video-codec` / `video-decoder` / `video-threads` | 再生中の映像形式、FFmpeg のデコーダー名、実際のスレッド数 |
| `audio-codec` / `audio-decoder` / `audio-backend` | 使用中の音声形式、デコーダー名、出力（`WASAPI` / `Core Audio` / `off`） |
| `hdr` / `tone-mapping` | 入力映像の種別（`pq` / `hlg` / `sdr`、表示前は `none`）、変換設定（`auto` / `off`） |
| `native-hdr` / `output` | ネイティブ HDR 出力の設定値（真偽値）と実際の出力形式（`hdr10` / `edr` / `sdr`） |
| `cache-limit` / `cache-bytes` | 履歴の設定上限（MiB）と基準コマを含む使用量（バイト）。転送用テクスチャを履歴に回した分は含む。デコーダー内で再利用する画像と表示バッファは別枠。再生アダプター上でプロセスが使うメモリ量は `gpu-bytes` で確認 |
| `backstep-rate` | 連続逆送りの目標速度（コマ/秒） |
| `rewinding` | 連続逆送りの動作中は `true`。この間、通常の再生は一時停止 |
| `cache-hits` / `refills` | キャッシュのヒット回数、再読み込み回数 |
| `prerolls` / `preroll-hits` | 連続コマ戻しで履歴の先読みが完了した回数、先読みした範囲が使われた回数 |
| `gpu-bytes` / `gpu-budget` | GPU メモリの使用量と予算（バイト）。Mac では Metal の割り当て量と推奨上限。統合メモリのためプロセスの常駐量と単純には合算できない |
| `presented` | 現在の描画先で受理された表示要求の累計。再描画を含む。ディスプレイへの走査完了は数えない |

シーク後などでコマ番号が未確定なら `status` は `frame=?` を返す。`get frame` は表示順を確認して番号を返す。`frame-seek` とともに、初めて遠い位置を指定すると照合に時間がかかる。別の端末から `status` で進捗を確認できる。終端を越えた場合や移動を取り消した場合は非ゼロで終了する。スクリプトでは[終了コード](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_automatic_variables#lastexitcode)を確認する。

```powershell
$frame = vcat ctl get frame
if ($LASTEXITCODE -eq 0) { $frame }
```

### 複数のプレイヤーを使い分ける

Mac のターミナルでは、各コマンドの前に `VCAT_INSTANCE` を指定する。省略時は通常のウィンドウを操作する。

```sh
VCAT_INSTANCE=left vcat -- "$HOME/Movies/編集前.mov" &
VCAT_INSTANCE=right vcat -- "$HOME/Movies/編集後.mov" &
# 両方のウィンドウが開いたら
VCAT_INSTANCE=right vcat ctl pause
VCAT_INSTANCE=left vcat
```

PowerShell では[環境変数](https://learn.microsoft.com/en-us/powershell/module/microsoft.powershell.core/about/about_environment_variables) `VCAT_INSTANCE` でプレイヤー名を指定する。起動時と `ctl` 実行時に同じ名前を使う。別の端末から操作するときは、その端末にも同じ名前を設定する。名前は ASCII 英数字・`_`・`-` の1～40文字で、大文字と小文字を区別する。不正な名前では接続を拒否する。`Remove-Item Env:VCAT_INSTANCE` で未設定に戻すと、以後のコマンドは通常の接続先を使う。

```powershell
# 同じ端末から二つのウィンドウを開き、それぞれに指示する
$env:VCAT_INSTANCE = 'left'
Start-Process vcat.exe -ArgumentList '"C:\動画 1\A.mkv"'
$env:VCAT_INSTANCE = 'right'
Start-Process vcat.exe -ArgumentList '"C:\動画 1\B.mkv"'

# 各ウィンドウが開いたら、right を一時停止し、left を前に出す
vcat ctl pause
$env:VCAT_INSTANCE = 'left'
vcat.exe
```

名前を分けると、再生位置、選択中の動画、音量などを独立に操作できる。動画のデコードやコマ履歴のメモリも各プレイヤーで使用する。同じ名前で複数のファイルを一斉に開いた場合、最後に処理したファイルが残る。処理順は保証されない。

`VCAT_CONFIG` が共通なら設定・再生履歴・マーカーの保存先も共通になる。設定を保存すると、そのウィンドウで変更した項目を最新のファイルに反映する。別ウィンドウの設定や表示中のマーカー一覧は自動更新しない。同じ設定項目、同じ動画の再生位置、同一コマのマーカー名は最後の変更を優先する。保存先も分ける場合は、各プレイヤーを起動する前に別フォルダの `config.toml` を `VCAT_CONFIG` に指定する。

## 他のツールから開く

以下は各ツールの設定例。vcat の `config.toml` には記入しない。どの例も、呼び出し元から継承した `VCAT_INSTANCE` に接続する。

### Neovim

`init.lua` に次の[ユーザーコマンド](https://neovim.io/doc/user/api/#nvim_create_user_command())を追加する。Windows では、初回の起動から窓を表示するために [`vim.uv.spawn`](https://neovim.io/doc/user/luvref/#uv.spawn()) に `hide = false` を渡す。

```lua
vim.api.nvim_create_user_command("Vcat", function(opts)
  local args = {}
  if opts.args ~= "" then
    args = { "--", vim.fn.fnamemodify(opts.args, ":p") }
  end
  local child, result
  local exe = vim.fn.has("win32") == 1 and "vcat.exe" or "vcat"
  child, result = vim.uv.spawn(exe, {
    args = args, detached = true, hide = false,
  }, function() child:close() end)
  assert(child, result)
  child:unref()
end, { nargs = "?", complete = "file" })
```

- Mac では `:Vcat ~/Movies/第2話.mkv` で動画を開く。
- Windows では `:Vcat C:\動画 1\第2話.mkv` で動画を、`:Vcat C:\動画 1` でフォルダを開く。空白を含むパスも引用符は不要。
- `:Vcat` だけなら同名の窓を呼び出す。起動していない場合は空の窓が開く。
- Windows の Neovim 0.10.3 の [`vim.system()`](https://neovim.io/doc/user/lua/#vim.system()) で新規に起動すると、この環境では動画を読み込んでも窓が隠れていた。すでに起動済みなら `:Vcat` または `vcat ctl activate` で表示できる。

### Emacs

Mac では `M-:` で次の式を評価する。GUI 版 Emacs で PATH を継承していない場合は、実行ファイルの引数に `/Applications/vcat.app/Contents/MacOS/vcat` を指定する。

```elisp
(let ((process-connection-type nil))
  (start-process "vcat" nil "vcat" "--" (expand-file-name "~/Movies/第2話.mkv")))
```

Windows では `M-:` で次の式を評価する。[`start-process`](https://www.gnu.org/s/emacs/manual/pdf/elisp.pdf#page=1170) に実行ファイルと引数を分けて渡す。[Windows 版の起動設定](https://github.com/emacs-mirror/emacs/blob/master/src/w32proc.c)をこの呼び出しだけ変更して、ウィンドウの表示と[空白を含むパスの引用処理](https://www.gnu.org/software/emacs/manual/pdf/emacs.pdf#page=682)を有効にする。日本語を表現できるシステムロケールを前提とする。

```elisp
(let ((w32-quote-process-args t)
      (w32-start-process-show-window t)
      (coding-system-for-write locale-coding-system))
  (start-process "vcat" nil "vcat.exe" "--" "C:/動画 1/第2話.mkv"))
```

### Yazi

Mac では [`%s1` 形式](https://yazi-rs.github.io/docs/configuration/yazi/#opener)を使う版の `~/.config/yazi/yazi.toml` に次の内容を追加する。

```toml
[opener]
vcat = [{ run = "vcat -- %s1", orphan = true, for = "unix" }]

[open]
prepend_rules = [{ mime = "video/*", use = "vcat" }]
```

[Windows の設定ファイル](https://yazi-rs.github.io/docs/configuration/overview/) `%APPDATA%\yazi\config\yazi.toml` に追加する。既存の節があれば中身を統合する。次はこのPCで確認した [Yazi 25.5.31 の引数形式](https://github.com/sxyazi/yazi/blob/v25.5.31/yazi-config/preset/yazi-default.toml)。[動画の優先ルール](https://yazi-rs.github.io/docs/configuration/yazi/#open)で、選択した先頭の1件を渡す。

```toml
[opener]
vcat = [{ run = 'vcat.exe -- "%1"', orphan = true, for = "windows" }]

[open]
prepend_rules = [{ mime = "video/*", use = "vcat" }]
```

[`%s1` 形式を使う版](https://yazi-rs.github.io/docs/configuration/yazi/#opener)では、上の `vcat =` の行だけを次に置き換える。25.5.31 では `%s1` がそのままファイル名として渡される。

```toml
vcat = [{ run = "vcat.exe -- %s1", orphan = true, for = "windows" }]
```

**確認範囲**　Windows の Neovim 0.10.3 と Yazi 25.5.31 から、空白と日本語の入った動画を開き、同じウィンドウでの切り替えを確認した。Mac の CLI では日本語や空白を含むパスと複数起動を確認した。Mac の各エディターからの呼び出し、Emacs と Yazi の `%s1` 形式は未検証。
