# vcat のインストール

[GitHub Releases](https://github.com/siroio/vcat/releases) で現在の先行版を開き、下の表で自分の環境に合うファイルを選ぶ。ダウンロードに GitHub アカウントは不要。どちらも再生用ライブラリを同梱している。

| 環境 | ファイル名の末尾 |
| --- | --- |
| Windows x64 | `-windows-x64-setup.exe` |
| Apple Silicon、macOS 15 以降 | `-macos-arm64.dmg` |

同じ Release の `SHA256SUMS.txt` でダウンロードしたファイルのハッシュを照合できる。以下のコマンドは 0.1.0-beta.2 の例。Windows 版は発行元のコード署名なし。Mac 版はアドホック署名で、Developer ID 署名と Apple の公証は受けていない。OS の警告が出る場合は、配布元とハッシュを確認する。

## 更新する

beta.1 からは一度だけ、このページの手順で新しい版を上書きインストールする。設定ファイルは残る。beta.1 で再開や音量がすでに保存されていれば、その値を使う。

1. F2 →「アップデート」を開く。安定版だけを使う場合は「先行版も確認する」をオフにして保存する。
2. 「更新を確認」を押す。新しい版があれば「ダウンロード」を押す。通常起動時には更新情報を取得しない。
3. サイズと SHA-256 の照合が終わったら、残したい設定を保存する。Windows は他の vcat を閉じ、「セットアップを開いて終了」を押して画面の案内に従う。Mac は「ディスクイメージを開いて終了」を押し、アプリを置き換える。

OS 付属の curl で GitHub の公開リリースを確認する。ダウンロード先は Windows が `%LOCALAPPDATA%\vcat\updates`、Mac が `~/Library/Caches/vcat/updates`。更新後に古いインストーラーを削除しても設定には影響しない。照合に失敗した場合は、そのファイルを実行せず、削除してから再取得する。

## Windows

1. vcat が起動していればすべて終了する。セットアップをダブルクリックし、画面に従ってインストールする。現在のユーザーだけが対象で、管理者権限は不要。
2. スタートメニューの「vcat」を開き、動画やフォルダをドロップする。
3. ダブルクリックで再生する場合は Windows の「設定」→「アプリ」→「既定のアプリ」で vcat を選び、使いたい拡張子を指定する。動画の右クリックメニュー「プログラムから開く」でも選べる。セットアップは現在の既定のアプリを変更しない。
4. 更新するときはセットアップでインストールを開始する前に vcat を終了する。削除するときは Windows の「インストールされているアプリ」から vcat を選ぶ。

```powershell
Get-FileHash -Algorithm SHA256 .\vcat-0.1.0-beta.2-windows-x64-setup.exe
```

動画の関連付け先は `%LOCALAPPDATA%\Programs\vcat\vcat.exe`。beta.1 でこのファイルを直接指定した場合も、更新後はコンソールを開かずに再生できる。

セットアップは PATH を変更しない。以下で現在の PowerShell から CLI を利用できる。標準の Windows 環境で `vcat` と入力すると、同じフォルダの `vcat.com` が実行される。シェルで出力を変数に入れる場合や終了コードを調べる場合は `vcat` または `vcat.com` を使う。`vcat.exe` は GUI アプリのため、シェルによっては終了を待たない。エディタがプロセスを直接起動して終了まで標準出力を読む場合は、引き続き `vcat.exe` も使える。

```powershell
$env:Path = "$env:LOCALAPPDATA\Programs\vcat;$env:Path"
vcat --version
vcat -- "$HOME\Videos"
```

設定、履歴、Lua プラグインは `%APPDATA%\vcat` に残る。

## Apple Silicon Mac

1. ダウンロードした DMG を開く。使用中の vcat があれば終了する。
2. ディスクイメージ内で `vcat.app` を `Applications` にドラッグする。更新するときは既存のアプリを置き換える。
3. ディスクイメージを取り出し、「アプリケーション」から vcat を起動する。起動が制限された場合は [Apple の案内](https://support.apple.com/ja-jp/guide/mac-help/mh40616/mac) を確認する。

```sh
shasum -a 256 vcat-0.1.0-beta.2-macos-arm64.dmg
```

Homebrew、Xcode、Rust は不要。ターミナルでも同じアプリを操作できる。

```sh
export PATH="/Applications/vcat.app/Contents/MacOS:$PATH"
vcat --version
vcat -- "$HOME/Movies" &
```

削除するときは終了後に `vcat.app` をゴミ箱に移す。設定、履歴、Lua プラグインは `~/Library/Application Support/vcat` に残る。

## 次にできること

- [再生・逆送り・マーカー・設定](../README.md)
- [CLI と Neovim、Emacs、Yazi からの操作](CLI.md)
- [Mac のキー操作と検証範囲](MACOS.md)

配布版は [FFmpeg](https://ffmpeg.org/) の共有ライブラリを [LGPL 2.1 以降](https://www.gnu.org/licenses/old-licenses/lgpl-2.1.html) の条件で使用する。同じ [Release](https://github.com/siroio/vcat/releases) の `-media-sources.tar` は対応するソースと再ビルド手順。クレジットとライセンスは Windows のインストール先の `notices`、Mac の `vcat.app/Contents/Resources/Notices` に収録している。
