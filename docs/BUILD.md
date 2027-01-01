# ソースからビルドする

このブランチ（`main`）のソースは Windows 向けです。配布版と同じコードを使う場合は [v0.1.0-beta.3 のソース](https://github.com/siroio/vcat/tree/v0.1.0-beta.3) と [Windows・Mac のビルド手順](https://github.com/siroio/vcat/blob/v0.1.0-beta.3/README.md#ソースからビルドする) を参照してください。

## Windows x64

- Rust stable（MSVC 版）、Visual Studio の C++ ビルドツール、Windows SDK（`fxc.exe` を含む）を用意する。
- [FFmpeg-Builds](https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases) の `ffmpeg-master-latest-win64-lgpl-shared.zip` を展開する。`FFMPEG_DIR` は `bin`、`lib`、`include` が入ったディレクトリを指す。

リポジトリのルートで PowerShell を開き、展開先を指定して実行する。`.local\ffmpeg-master-latest-win64-lgpl-shared` に置いた場合は1行目を省略できる。

```powershell
$env:FFMPEG_DIR = 'C:\sdk\ffmpeg-master-latest-win64-lgpl-shared'
.\build.ps1 -Test
.\target\release\vcat.exe -- 'C:\動画\第2話.mp4'
```

[build.ps1](../build.ps1) は Release ビルドを作り、実行に必要な DLL を同じディレクトリにコピーする。`-Test` を付けると通常のテストも実行する。デバッグ用には `-DebugBuild` を指定する。

動作確認に使用した組み合わせは Rust 1.101.0 と FFmpeg `N-130976-g4bb3912254-20261227`。Rust のバージョンは固定していない。

## Windows での追加テスト

GPU や実際のウィンドウを使うテストは別途実行する。ウィンドウを開くテストでは専用の `VCAT_INSTANCE` を使用する。コーデックとキーフレーム間隔を指定する試験の素材は[再測定の手順](VERIFICATION.md#再測定)に沿って用意する。

```powershell
$env:PATH = "$env:FFMPEG_DIR\bin;$env:PATH"
cargo test --workspace --locked -- --test-threads=1
cargo test --locked -p vcat-decode --test hdr --test decode -- --ignored --test-threads=1
cargo test --locked --bin vcat -- --ignored --test-threads=1 vp9_pressure forward_decode
cargo test --locked --test playback --test captions --test features --test instances -- --ignored --test-threads=1
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

[設計](../DESIGN.md) · [検証結果と制約](VERIFICATION.md) · [操作ガイド](GUIDE.md)
