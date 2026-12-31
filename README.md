# vcat

Windows と Apple Silicon Mac 向けの動画プレイヤー。Rust と GPUI で操作画面を作り、FFmpeg のライブラリを直接呼び出す。対応する動画は Windows で D3D11VA と Direct3D 11、Mac で VideoToolbox と Metal を使って再生する。通常の視聴画面からコマ指定、左右比較、マーカー、区間リピートを呼び出せる。

## インストール

[GitHub Releases](https://github.com/siroio/vcat/releases) で先行版を配布。Windows x64 では `-windows-x64-setup.exe`、Apple Silicon Mac（macOS 15 以降）では `-macos-arm64.dmg` を選ぶ。どちらも再生ライブラリを同梱し、Homebrew や FFmpeg の追加インストールは不要。

Windows の発行元署名と Apple の公証は未取得。[導入・削除・バージョン確認](docs/INSTALL.md) を参照。配布版は [FFmpeg](https://ffmpeg.org/) を [LGPL 2.1 以降](https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html) の条件で使用し、対応するソースと再ビルド手順を同じ Release の `-media-sources.tar` に収録している。

beta.1 からは一度だけ [Releases](https://github.com/siroio/vcat/releases) から上書きインストールする。beta.2 以降は F2 → アップデート →「更新を確認」から次の版を取得できる。起動時に更新のための通信は行わない。

## 起動する

**Apple Silicon Mac** では [Mac 版の導入と操作](docs/MACOS.md) を参照。`vcat.app` を Finder で開くか、ターミナルから起動する。

```sh
vcat -- "$HOME/Movies/第2話.mp4"
vcat -- "$HOME/Movies"
```

**Windows** ではスタートメニューから開く。ソースからビルドした場合は次のように起動する。

```powershell
.\target\release\vcat.exe
.\target\release\vcat.exe -- 'C:\動画\第2話.mp4'
.\target\release\vcat.exe -- 'C:\動画'
```

引数なしで開いた空の画面では、左下の「ファイルを開く」「フォルダーを開く」を選ぶか、動画やフォルダをドロップする。空の画面をダブルクリックするとファイル、右クリックするとフォルダを選べる。

起動中に別の動画やフォルダを指定すると、同じウィンドウで開く。引数なしで再び起動すると、最小化・非表示だった窓も復元し、前面表示を要求する。Windowsが切り替えを制限したときはタスクバーで知らせる。[複数の窓で同時に再生する](docs/CLI.md#複数のプレイヤーを使い分ける)には、端末ごとに異なる `VCAT_INSTANCE` を指定する。

単体ファイルを開くと、同じフォルダの再生リストをバックグラウンドで作る。フォルダ指定なら直下の動画を「第1話、第2話、第10話」の順に並べ、先頭から再生する。サブフォルダには入らない。

自動送りが有効なとき、フォルダを開いた場合と動画の終了後は、最初のコマを読めないファイルを飛ばす。全件が失敗したら最大1周で停止する。ファイルを直接選択した場合や手動で前後に移動した場合は、失敗したファイルのエラーを表示する。

Mac では次の表の Ctrl を ⌘ に置き換えられる。設定は ⌘,、動画を開く操作は ⌘O、フォルダは ⇧⌘O。

| 操作 | キー・マウス |
| --- | --- |
| 再生・一時停止 | Space、映像のクリック |
| 1コマ戻す・進める | ← / → または `,` / `.`。自動で一時停止し、長押しで連続移動。操作バーの「1コマ戻す」も長押し可能 |
| 指定した秒数だけ戻す・進める | Shift+← / Shift+→。初期値は5秒。F2 → 再生で変更 |
| 指定時刻へ移動 | シークバーをクリック、またはドラッグして離す。ポインターを止めると縮小プレビュー |
| 前・次の動画 | P / N |
| 0.25倍ずつ減速・加速、等速に戻す | `[` / `]`、等速に戻すには `0` |
| 音量・ミュート | ↑ / ↓、ホイール、音量フェーダーのドラッグ。ミュートは M |
| 音声・字幕トラックを切り替える | A / S |
| ファイル・フォルダを開く | Ctrl+O / Ctrl+Shift+O |
| 再生リストを開く・検索 | F3 / Ctrl+F。項目にポインターを合わせると並べ替えや一覧からの除外ができる。動画ファイルは変更しない |
| キー・マウスの操作を変更 | F1。操作の検索、追加、変更、解除、既定に戻す操作ができる |
| 設定を開く・閉じる | F2 または Ctrl+, |
| 全画面切り替え | F。Esc は入力・設定・パネルを閉じるか、全画面を解除。通常表示での既定動作は終了 |

再生ボタンの右にある時刻をクリックするとコマ番号に切り替わる。レビュー中はクリックでコマ番号の入力欄に移る。再生中の全画面では、パネルを閉じて操作部からポインターを離すと約2.3秒で再生バーが隠れる。

## コマ単位で確認する

**F4** でレビューを開く。細かい時間目盛りと、必要な操作だけを展開できるパネルが表示される。ショートカットはパネルを閉じたままでも使える。

| 操作 | 既定のキー・マウス |
| --- | --- |
| 指定コマへ移動 | Ctrl+G → 1から始まる番号を入力 → Enter。移動先で一時停止 |
| 基準コマを固定・比較 | R で左に固定し、← / → で右のコマを変える。Shift+ドラッグで境界を移動、C で比較表示を切り替え |
| 拡大・位置調整 | Ctrl+ホイール、Ctrl と ＋ / −、Ctrl+ドラッグ。Ctrl+0 で全体表示 |
| 区間リピート | I で A、O で B を設定。A から B の直前までを繰り返す。L でオン・オフ、U で解除 |
| マーカーを記録 | K。レビューから名前の入力、移動、削除ができる。チャプターのある動画では章も選べる |
| 現在のコマを保存・コピー | F8 で PNG 保存、Ctrl+C でクリップボードにコピー |

PNG は動画と同じ場所の `vcat-frames` フォルダに保存する。画像は元の画素数の SDR で、字幕・拡大・比較線を含まない。比較と縮小プレビューは HDR10・EDR 出力中は使えない。

### 2本の動画を同期して比べる

F4 →「コマ比較」→「動画を開く」で参照動画を選ぶ。右が再生中の動画、左が参照動画。音声は再生中の動画だけから出る。左の動画が遅れている場合は「コマ補正」をプラスにすると、参照側の後のコマを表示する。数値を押すと0に戻る。

「差分」は同じ位置のRGBの絶対差を表示する。一致する部分は黒になる。「差分」を繰り返し押すと、等倍・4倍・16倍の順に切り替わる。圧縮による小さな違いを探すときに使える。両映像の解像度が違っても画面内の相対位置で照合する。比較の × で参照動画を解放する。「現在」や C は比較表示を一時的に隠す。

マーカーを付けると、動画のパス、表示時刻、同一時刻での出現順と名前を設定の隣の `config.markers.toml` に記録する。再生位置の自動記録とは独立している。

## 視聴中に調整する

**F2** で「環境設定」を開く。左の一覧、Ctrl+Tab / Ctrl+Shift+Tab、左右キーでカテゴリを切り替える。Tab / Shift+Tab で選択欄に移動し、Enter または ↓ で候補を開く。上下キーで選び、Enter で決定、Esc で閉じる。長いページはホイールや PageDown / PageUp でスクロールする。

音量とミュートは通常終了時に自動で記憶する。他の変更を次回も使うには「保存」、Ctrl+S（Mac は ⌘S）または `vcat ctl save-settings` を使う。保存時には TOML のコメントと未変更の設定を保持する。

| 設定ページ | できること |
| --- | --- |
| 再生 | 0.25～4.00倍の再生速度と変更幅、シーク幅、自動再生、自動送り、リピート、前回位置からの再開 |
| 映像 | コマ送りと逆送りの速さ、履歴の上限、HDR 出力。映像情報から解像度や GPU 使用量を確認できる |
| 音声 | 出力先と形式、トラック、遅延、ピーク表示、音量と変更幅、ミュート解除の挙動、音量の記憶 |
| [デコーダー](docs/DECODERS.md) | H.264 や HEVC の GPU 優先・CPU 指定、CPU スレッド数、AAC・MP3 などの実装選択。使用中のデコーダーも確認できる |
| [ミキサー](docs/DECODERS.md#ミキサー) | 出力レート、バッファ、左右の入れ替え、モノラル化、バランス、プリアンプと3バンド EQ |
| 字幕 | 内蔵・外付け字幕の選択と追加、表示時刻、下欄の文字サイズ・色・行数 |
| 画面表示 | 起動時の幅、タイトルのパス表示、全画面の操作欄を隠す時間、シークプレビューと待ち時間 |
| キー・マウス | キーやマウスの割り当てを編集。修飾キーや Lua コマンドも使える |
| プラグイン | [Lua スクリプト](docs/LUA.md)の追加、有効化、個別設定、再読み込み、コマンドの実行 |
| プロファイル | 現在の設定を名前付きで保存、別の設定に切り替え、使わない設定を削除 |
| アップデート | 新しいバージョンの確認、先行版の選択、ダウンロードと検証、インストーラーを開く操作 |

音声は Windows で WASAPI 共有モード、Mac で Core Audio を使用する。既定は48 kHzのステレオ。出力レートが自動なら「出力先に合わせる」は出力機器のサンプルレートと最大8チャンネルの配置を使う。出力機器が外れたら映像を継続し、再接続したときに同期を取り直す。出力先を ID で指定した場合は、他の機器に切り替えない。

動画と同じフォルダにある `第2話.srt`、`第2話.ja.vtt` などを自動検出する。音声と字幕の遅延は正の値で遅く、負の値で早くなる。

- SRT・WebVTT は映像の下にテキストで表示する。
- ASS・SSA は libass でスタイル、配置、移動やカラオケ効果を描き、映像に合成する。MKV の添付フォントは合計16 MiBまで読み込む。
- PGS（内蔵または `.sup`）、VobSub（内蔵または同名の `.idx` と `.sub`）の画像字幕は映像に重ねる。外付けのテキスト字幕は UTF-8。テキストと IDX は各4 MiBまで。

HDR 映像（PQ・HLG）は既定で SDR に変換する。対応画面でネイティブ出力を有効にすると、10ビットの PQ・BT.2020 映像で Windows は HDR10、Mac は EDR 出力を試す。実際の出力は映像設定か `vcat ctl get output` で確認できる。

## CLI から操作する

`vcat` が PATH にある場合、別の端末で次のように操作できる。

```powershell
vcat ctl pause
vcat ctl frame-seek 150
vcat ctl compare pin
vcat ctl frame-step -1
vcat ctl get frame
vcat ctl seek 12.50
vcat ctl speed 1.25
vcat ctl settings subtitle
vcat ctl status
```

`status` は照合を待たずに状態を返し、コマ番号が未確定なら `frame=?` を表示する。`get frame` と `frame-seek` は必要な範囲の表示順を調べ、結果を待って終了する。処理に失敗した場合は非ゼロで終了する。`get position` は表示中の映像の時刻を秒で返す。[全コマンド、複数起動、Neovim・Emacs・Yazi の設定例](docs/CLI.md)

## 設定と Lua

設定は [config.toml の例](examples/config.toml) を参考に Windows は `%APPDATA%\vcat\config.toml`、Mac は `~/Library/Application Support/vcat/config.toml` に置く。省略時は既定値で起動する。`VCAT_CONFIG` で別の TOML を指定できる。F1で変更したキーとマウス操作は「保存」で同じ TOML に残る。環境設定の「プロファイル」で名前を付けて保存すると、再生用と編集用で切り替えられる。プラグインの有効化は全プロファイルで共通。

**音量の初期値は30%。** 以前に保存した音量は0%も含めて優先する。終了時の音量とミュートを記録したくない場合は「音声」で記憶をオフにして保存する。複数のプレイヤーが同じ設定を使う場合、他のプレイヤーが先に保存した音量やミュートは終了時に上書きしない。

**再生位置の記録は既定でオフ。** 以前の設定に `playback.resume = true` があれば引き継ぐ。有効にすると、一時停止、動画の切り替え、終了時にファイルパスと位置などを設定と同じ場所の `config.positions.toml` に平文で最大200件記録する。最後まで再生するとその動画の記録を削除する。手動で開き直すときに復元し、自動送りでは先頭から再生する。

コマ番号の照合が必要なときだけ、読み取った時刻の索引を設定と同じ場所の `config.frame-index` に保存する。上限は4 MiB×16枠。動画のパスや画素は含まない。`resume = false` は索引のディスク読み書きも止める。既存のファイルは削除しない。

- `playback.repeat` は `"off"`、`"one"`、`"all"`。1本のリピートは `auto_next` より優先する。リスト末尾から先頭に戻るには `auto_next = true` と `repeat = "all"` を指定する。
- `video.hwdec = "no"` で CPU を既定にする。形式ごとの指定があればそちらを優先する。表示には D3D11 または Metal を使用する。
- `cache.frame_limit_mib` は表示中の1枚を除く GPU 履歴の予算。既定は128 MiB。通常再生では直前の2～3コマ、F4 のレビューでは最大24コマを予算内で残す。長い GOP の動画で D3D11VA の出力面を使える場合は、直前の1コマだけをコピーで残し、より古いコマはデコーダーの出力を再利用する。比較は1枚分を差し引く。0 なら固定を解除し、戻るたびに再デコードする。デコーダーの出力面や表示バッファは別枠。
- **逆送り**は押した瞬間に1コマ戻り、通常は約0.5秒で毎秒30コマを目標に連続で戻る。長い GOP を復元中で履歴が少ないときは、連続動作の開始目安を押し始めから最長1秒まで延ばす。1枚ずつ順番に描画し、処理が間に合わなければ速度を落とす。離すと連続動作が止まる。前進の長押しは OS のキーリピートと `frame.step_rate` に従う。
- F2 → 映像 →「逆送りの速さ」で毎秒24コマなどに変更できる。CLI なら `vcat ctl backstep-rate 24` で変更し、`vcat ctl save-settings` で保存する。既存の TOML に `frame.backstep_rate = 15` があればその値が優先される。長い GOP の動画は再生前に F4 を開くと、より多くのコマを履歴に残せる。
- CLI で連続逆送りを始めるには `vcat ctl rewind on`、停止は `vcat ctl rewind off`。`vcat ctl get rewinding` で動作中か確認できる。

F2 → プラグイン →「サンプル追加」で [step.lua](examples/step.lua) を試せる。`step` にチェックを入れて「設定」を開くと、移動コマ数、方向、マーカー名を変更できる。「保存」で次回も有効になる。

[review.lua](examples/review.lua) を設定ファイルと同じ場所の `plugins/review.lua` にコピーし、次の内容を既存の各節に反映すると、B で再生位置を記録し J で戻れる。CLI でも `vcat ctl plugin mark` と `vcat ctl plugin jump` が使える。

```toml
[plugins]
enabled = ["review"]

[keybinds]
b = "plugin mark"
j = "plugin jump"
```

[compare.lua](examples/compare.lua) を同様に配置し、`enabled = ["review", "compare"]` とすると、`vcat ctl plugin diffnext -2` で次の動画を2コマ戻して差分を表示できる。スクリプトを更新したら `vcat ctl plugins reload` を実行する。読み込みに失敗した場合は直前のプラグインが動き続ける。

独自コマンドは引数を1つ受け取り、組み込み操作を最大16個まで順番に実行できる。再生リスト、マーカー、チャプターの参照、比較状態、イベントの詳細は [Lua API](docs/LUA.md) を参照。

指定されたプラグインごとに Lua 5.4 を初期化する。未使用時は VM を作らない。メモリ上限は各8 MiB。長いループを抑えるため、2,000命令ごとに10 ms の目安を超えたか確認する。信頼できるローカルスクリプトのみを有効にする。

## ソースからビルドする

### Apple Silicon Mac

macOS 15 以降の arm64 環境で Xcode、Metal コンパイラ、Rust stable と Homebrew を用意する。

```sh
brew install ffmpeg@8 libass
./build-macos.sh
open target/release/vcat.app
```

CLI は `target/release/vcat`。アプリも同じ実行ファイルを含む。実行先にも FFmpeg 8 と libass の共有ライブラリが必要。[導入手順と確認範囲](docs/MACOS.md) を参照。

### Windows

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
cargo test --workspace --locked -- --test-threads=1
cargo test --locked -p vcat-decode --test hdr --test decode -- --ignored --test-threads=1
cargo test --locked --bin vcat -- --ignored --test-threads=1 vp9_pressure forward_decode
cargo test --locked --test playback --test captions --test features --test instances -- --ignored --test-threads=1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

コーデックとキーフレーム間隔を指定する試験は、[再測定の手順](docs/VERIFICATION.md#再測定)に従って素材を用意する。

## 現時点の制約

逆送りではコマを飛ばさず、復元に時間がかかるときは速度を落とす。特にキーフレームの間隔が長い動画をシークした直後は、前の区間まで戻るのに時間がかかる。Windows の実測値は[4K・GOP 240～960の逆送り](docs/VERIFICATION.md#複数窓の調整後に単独で逆送りした結果)と[複数窓での再生](docs/VERIFICATION.md#複数窓の通常再生と逆送り)にまとめた。

シーク可能なローカル動画が対象。時刻索引がない入力では先頭からの再デコードが必要になる。ASS の描画面は最大1920×1080相当。音声出力は共有モードで、接続先によってはチャンネル変換が入る。動画表示用のデバイスを失った場合は表示位置を保って最大3回再生成する。物理機器の抜き差し、ドライバーリセット、HDR10・EDR モニターでの色の目視確認は未実施。[検証結果と限界](docs/VERIFICATION.md) と [設計](DESIGN.md) に詳細をまとめている。
