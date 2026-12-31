# 先行版の配布手順

インストールする人は [導入ガイド](../docs/INSTALL.md) を参照。

[Installers](../.github/workflows/installers.yml) は検証用ブランチの更新でビルドし、同じコミットに `vX.Y.Z-beta.N` タグが付いた時点で GitHub Releases に先行版を公開する。通常の `main` の更新では配布しない。

1. ルートの `Cargo.toml` と `Cargo.lock` の vcat のバージョンを合わせ、[リリース本文](RELEASE.md) と署名状況を確認する。
2. 配布するコミットを `verify/installers` に push する。[Actions](https://github.com/siroio/vcat/actions) で両 OS のインストール試験とファイルの検証が成功するまで待つ。
3. 同じ実行の成果物 `vcat-X.Y.Z-beta.N` をダウンロードし、`SHA256SUMS.txt` を照合する。Windows では実機の D3D11VA で 4K 素材のコマ戻しも確認する。
4. 公開時に、その実行のコミット ID を指す新しいタグ `vX.Y.Z-beta.N` を push する。タグとバージョンが一致し、同じコミットの検証が成功している場合のみ、テスト済みのファイルを再ビルドせずに公開する。統合した成果物の保存期間は 14 日間。
5. [Releases](https://github.com/siroio/vcat/releases) から Windows 用 EXE、Apple Silicon 用 DMG、メディアライブラリのソース、SHA-256 一覧を取得し、検証時のファイルと照合する。

## ビルドと検証

- Windows 用の共有ライブラリは Ubuntu でクロスコンパイルする。Windows ランナーでユーザー単位のインストール、起動、上書き、アンインストールと設定の保持を確認する。`test-installer.ps1` は使い捨ての GitHub ホステッドランナー専用。
- Mac 版は同じ Apple Silicon ランナーでライブラリの準備から DMG の検証まで行う。ディスクイメージから日本語を含む別のパスにコピーし、取り出した後に署名、依存先、VideoToolbox、Metal、CLI、Lua を確認する。
- メディアライブラリを変更するときは [ソースの固定とビルド方法](runtime/README.md) を確認する。配布用の FFmpeg と素材生成用の FFmpeg は別々に用意する。
