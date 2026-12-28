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

`get volume` は音量、`get muted` は `true` / `false`、`get repeat` は `off` / `one` / `all` を返す。音量とミュートは vcat のみに適用される。

ほかに `get` で指定できる項目は `file`、`state`、`position`・`duration`（秒）、`frame`・`index`（1始まり）、`count`、`resolution`、`decoder`、`audio`、`cache-bytes`、`cache-hits`、`refills`、`gpu-bytes`、`gpu-budget`、`error`。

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
