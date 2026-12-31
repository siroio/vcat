# Apple Silicon Mac で vcat を使う

macOS 15 以降の Apple Silicon が対象。Finder 用の `vcat.app` とターミナルの `vcat` は同じ arm64 実行ファイルを使う。

## 配布版を使う

[GitHub Releases](https://github.com/siroio/vcat/releases) の `-macos-arm64.dmg` を開いて `vcat.app` を Applications にドラッグする。配布用の DMG には再生ライブラリが含まれるため、Homebrew は不要。[インストールと初回起動](INSTALL.md) に署名やハッシュの確認方法を記載している。

## 開発用の ZIP を使う

1. 実行する Mac に [Homebrew の FFmpeg 8](https://formulae.brew.sh/formula/ffmpeg@8) と [libass](https://formulae.brew.sh/formula/libass) を入れる。
2. [Apple Silicon の検証結果](https://github.com/siroio/vcat/actions?query=branch%3Averify%2Fapple-silicon)で、成功したリリースビルドの成果物 `vcat-macos-arm64.zip` を入手し、展開する。GitHub へのログインが必要。保存期間を過ぎたら下記手順でビルドできる。
3. `vcat.app` を「アプリケーション」（`/Applications`）に置き、Finder から動画を開く。動画を右クリックして「このアプリケーションで開く」から選ぶか、ファイルやフォルダをアイコンにドロップする。

```sh
brew install ffmpeg@8 libass
```

ZIP に共有ライブラリは含めていない。標準の arm64 Homebrew 環境で `ffmpeg@8` を使用する。無指定の `ffmpeg` は ABI が異なる場合がある。検証用アプリはアドホック署名で、Developer ID 署名と Apple の公証は行っていない。起動時に警告が出た場合は入手元とビルド結果を確認する。[Apple の案内](https://support.apple.com/ja-jp/guide/mac-help/mh40616/mac)も参照。

## ソースからビルドする

arm64 の Rust stable、Xcode と Metal コンパイラが必要。リポジトリのルートで実行する。

```sh
uname -m
rustc -vV
xcrun -sdk macosx metal --version
brew install ffmpeg@8 libass
./build-macos.sh
open target/release/vcat.app
```

`uname -m` は `arm64`、Rust のホストは `aarch64-apple-darwin` を使用する。Metal コンパイラが見つからないときは [Xcode の追加コンポーネント](https://developer.apple.com/documentation/xcode/downloading-and-installing-additional-xcode-components)を確認する。Xcode 26 では `xcodebuild -downloadComponent MetalToolchain` でも導入できる。

`build-macos.sh` は実行ファイルのアーキテクチャ、最小 OS バージョン、共有ライブラリの参照先、署名、ヘルプの起動を検査する。出力先は既定で `target/release`。同じ場所に `vcat`、`vcat.app`、`vcat-macos-arm64.zip` ができる。

- `--debug` で `target/debug` に開発版を作る。既存の実行ファイルを使う場合は `--no-build` を指定する。
- `CARGO_TARGET_DIR` で出力先を変更できる。独自の共有 SDK を使う場合は `FFMPEG_DIR` と `LIBASS_DIR` に各 SDK の `include` と `lib` の親を指定する。テストには `$FFMPEG_DIR/bin/ffmpeg` も必要。

## CLI と操作

インストールしたアプリの実行ファイルを PATH に追加すると、[Neovim、Emacs、Yazi の設定例](CLI.md#他のツールから開く)も使える。ソースからビルドした直後は同様に `$PWD/target/release` を追加する。

```sh
export PATH="/Applications/vcat.app/Contents/MacOS:$PATH"
vcat -- "$HOME/Movies/第2話.mp4" &
# 窓が開いたら
vcat ctl pause
vcat ctl frame-seek 120
vcat ctl frame-step -1
vcat ctl get frame
vcat ctl get decoder
vcat ctl snapshot
```

コマ番号は 1 始まり。単一ファイルから再生すると同じディレクトリの動画を後から一覧に加える。フォルダを開くと直下の動画を自然順に並べる。外付けドライブなどの AppleDouble メタデータ（`._` で始まる項目）は一覧から除外する。

| 操作 | Mac のキー |
| --- | --- |
| ファイル・フォルダを開く | ⌘O / ⇧⌘O |
| 再生・一時停止 | Space |
| 1コマ戻す・進める | ← / → または `,` / `.` |
| 設定を開く・保存する | ⌘, / ⌘S |
| フレーム指定・コピー | ⌘G / ⌘C |
| ウィンドウを閉じる・終了 | ⌘W / ⌘Q |

設定は `~/Library/Application Support/vcat/config.toml`。Windows と同じ [TOML の例](../examples/config.toml) を使用できる。Mac では ⌘ と Control が共通の `ctrl+` 割り当てを使う。`cmd+` と `option+` もそれぞれ `ctrl+` と `alt+` として読み込む。Lua は設定と同じ場所に `plugins` ディレクトリを作り、[Lua API](LUA.md) の手順で有効にする。

通常は同じ名前のウィンドウを再利用し、引数なしで再度起動するとその窓を前に出す。別の動画を同時に開くときは [`VCAT_INSTANCE`](CLI.md#複数のプレイヤーを使い分ける) を変える。アプリと CLI は同じユーザーの非公開ディレクトリ内の Unix ドメインソケットで通信する。

## 映像と音声

- `vcat ctl get decoder` は `videotoolbox` または `cpu`。VideoToolbox が返す NV12・P010 を Core Video 経由で Metal に渡す。入力やコーデックが非対応なら CPU デコードを試す。`videotoolbox` は使用経路を示し、チップ内の専用回路が常に使われるという保証はない。
- 既定の履歴上限は表示中のコマを除いて 128 MiB。共有できる画素面は表示時にだけ Metal に割り当て、表示しないコマのテクスチャを作らない。`get cache-bytes` は履歴の使用量。`get gpu-bytes` は [Metal デバイス全体の割り当て量](https://developer.apple.com/documentation/metal/mtldevice/currentallocatedsize) で、履歴以外の領域も含む。Apple Silicon は統合メモリを使うため、プロセスの常駐量と合算しない。
- PQ・HLG は既定で SDR に変換する。対応画面で `vcat ctl native-hdr on` を指定し、10 ビット PQ・BT.2020 の入力で `vcat ctl get output` が `edr` なら EDR 出力中。比較、縮小プレビューは SDR で使用する。
- 音声は Core Audio を使う。`vcat ctl get audio-devices` で出力先を列挙できる。既定はステレオ、48 kHz。5.1、7.1、機器に合わせる設定も選べる。出力先を固定した場合、取り外しても別の出力先に自動で切り替えない。

## 再検証

```sh
export MACOSX_DEPLOYMENT_TARGET=15.0
export FFMPEG_DIR="$(brew --prefix ffmpeg@8)"
export LIBASS_DIR="$(brew --prefix libass)"
export PATH="$FFMPEG_DIR/bin:$PATH"
./build-macos.sh
cargo test --locked --release --workspace -- --test-threads=1
cargo test --locked --release -p vcat-render --lib macos::tests::staging_uhd_history_does_not_allocate_metal_plane_views -- --exact --ignored --nocapture
cargo test --locked --release -p vcat-decode --test decode --test hdr -- --ignored --test-threads=1
cargo test --locked --release --test macos --test playback --test captions -- --ignored --test-threads=1
bash packaging/macos/test-app.sh target/release/vcat.app
```

GUI 試験はログイン済みのセッションで実行する。アプリの試験では `open` を使って日本語と空白を含む動画およびフォルダを開き、実際のウィンドウで Metal の描画要求が受理されることを確認する。サンプルの [review.lua](../examples/review.lua) で記録したコマへの復帰もテストする。クリップボードへの PNG 書き込みは検証用ランナーでのみ有効にしている。音声機器のある環境では `cargo test --release --locked --test features -- --ignored` で無音の素材を使い、出力先の切り替えと再起動後の設定復元も確認できる。

### 4K の連続逆送りを測る

上の環境変数を設定してから実行する。[検証ワークフロー](../.github/workflows/apple-silicon.yml) と同じ H.264・30 fps の素材を生成する。キーフレーム間隔を変えて試す場合は `-g 90` を `-g 30` に変更する。

```sh
work=$(mktemp -d)
export VCAT_REVERSE_PROBE="$work/uhd.mp4"
ffmpeg -v error -nostdin -f lavfi -i 'testsrc2=s=3840x2160:r=30:d=6' -an \
  -c:v libx264 -preset ultrafast -threads 3 -g 90 -bf 3 -sc_threshold 0 \
  -pix_fmt yuv420p "$VCAT_REVERSE_PROBE"
VCAT_REVERSE_FROM=step VCAT_REVERSE_FPS=30 cargo test --release --locked \
  --bin vcat player::tests::measure_rewind_hold -- --exact --ignored --nocapture
```

実際の再生スレッドを使い、171コマ目から150コマ戻す。Metal の描画先は3840×2160の画面外バッファ。各コマの時刻と順序、描画要求数、履歴のバイト上限を検査する。`fps` はキーを押した直後の1枚と最初のリピートまでの待ちを除いた連続区間の速度。GitHub の Mac は仮想環境のため、速度は合否と分けて記録する。長い GOP では全コマの復元を優先するため、設定速度を下回ることがある。

### 確認が必要な環境

Intel Mac は対象外。物理ディスプレイ上の HDR の見え方、スピーカー各チャンネルの実出力、USB 機器の抜き差しは実機確認が必要。
