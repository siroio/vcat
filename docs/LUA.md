# vcat の Lua プラグイン

## 設定画面から使う

1. 環境設定の「プラグイン」を開く。`vcat ctl settings plugins` でも開ける。
2. 「フォルダーを開く」で設定ファイルの隣の `plugins` フォルダーを開き、信頼できる `.lua` ファイルを置く。ファイル名は半角英数字、ハイフン、アンダースコアを使う。「サンプル追加」で [step.lua](../examples/step.lua) を作ることもできる。既存ファイルは上書きしない。
3. 「再読み込み」で一覧を更新し、使うファイルにチェックを入れる。新しいファイルは手動で有効にするまで実行されない。読み込みに失敗したら表示されたエラーを確認し、修正後にもう一度チェックを入れる。
4. 「設定」で値を変更する。整数や文字列はクリックして入力し、Enter で適用、Esc でキャンセルする。「初期値」でスクリプトの既定値に戻る。「実行」は一覧のコマンドを引数なしで呼び出す。
5. 「保存」で次回起動時にも同じ状態にする。有効なファイルと設定値は全プロファイル共通。無効にしても設定値は残る。

有効なスクリプトを書き換えた場合は「再読み込み」を使う。1件でも失敗した場合は変更前のスクリプトで動作を続けるので、修正して再試行できる。

## CLI と TOML

次の例では、動画を開いてからサンプルを有効にし、6コマ戻って「見直し」のマーカーを付ける。

```sh
vcat ctl plugins enable step
vcat ctl plugins set step frames 6
vcat ctl plugins set step backward true
vcat ctl plugins set step marker "見直し"
vcat ctl plugin skip
vcat ctl save-settings
```

`vcat ctl get plugins` は有効にしたファイル名を拡張子なしで1行ずつ返す。`vcat ctl plugins reset step marker` でマーカー名を初期値に戻し、`vcat ctl plugins disable step` でサンプルを無効にする。変更を残す場合は `vcat ctl save-settings` を実行する。

手動で設定する場合は [compare.lua](../examples/compare.lua) と [step.lua](../examples/step.lua) を `plugins` に置き、既存の TOML に次の指定を加えて vcat を起動する。

```toml
[plugins]
enabled = ["compare", "step"]

[plugins.options.step]
frames = 6
backward = true
marker = "見直し"

[keybinds]
"ctrl+h" = "plugin skip"
"ctrl+j" = "plugin diffnext -2"
"ctrl+k" = "plugin align 1"
```

`vcat ctl plugin diffnext -2` はリストの次の動画と比較し、その動画を2コマ戻して差分を表示する。`vcat ctl plugin align 1` は参照動画を1コマ進める。

## コマンドの定義

任意の `options` テーブルには、設定画面に表示する項目とその初期値を書く。キーにはコマンド名と同じ文字を使用し、値は真偽値、整数、または1行256文字以内の文字列にする。コマンドとイベントには、呼び出すたびにそのスクリプト専用の `s.options` が渡る。値を変えても再読み込みは不要。Lua からテーブルを書き換えても次回には残らない。保存済みの値が宣言と異なる型の場合は初期値を使う。

表示名を変える場合は `option_labels` にキーと表示名の組を追加する。省略するとキーがそのまま表示される。

```lua
return {
    options = { frames = 5 },
    option_labels = { frames = "移動コマ数" },
    commands = {
        jump = function(s) return "frame-step " .. s.options.frames end,
    },
}
```

ファイルは `commands` と `events` の片方または両方を含むテーブルを返す。登録名には半角英数字、ハイフン、アンダースコアを使う。コマンド名はプラグイン間で重複させない。

```lua
local last

return {
    events = {
        open = function() last = nil end,
    },
    commands = {
        remember = function(s) last = s.position end,
        recall = function()
            if last then return { "pause", string.format("seek %.6f", last) } end
        end,
        label = function(s, text)
            if s.file ~= "" and text then return "mark " .. text end
        end,
    },
}
```

- `vcat ctl plugin label "テイク 2"` の第2引数には `"テイク 2"` が渡る。省略時は `nil`。名前と引数の合計は改行なしで最大4096バイト。
- コマンドは `nil`、[組み込みコマンド](CLI.md) の文字列、または最大16個の文字列を1から順番に並べた配列を返す。全件の構文を検証してから実行する。途中で失敗したときはそこで止まり、完了済みの操作は維持する。CLI は最後の操作の応答を返す。
- `frame-seek` は配列の末尾だけに置ける。照合が必要な場合はプレイヤーが非同期で移動する。後続の外部処理では `get pending-frame`、`get error`、`get frame` を確認する。
- 再帰的な `plugin`、管理用の `plugins`、`quit` は返せない。
- `vcat ctl get plugin-commands` は登録済みのコマンド名を1行ずつ返す。`vcat ctl plugins reload` は現在有効なファイルをすべて読み直し、成功時だけ入れ替える。成功すると Lua のローカル変数も初期化される。TOML を直接編集した場合は次の起動時に反映される。

## 状態の読み取り

コールバックの第1引数 `s` はその時点の情報を持つ。時刻の単位は秒。`_us` 付きは整数のマイクロ秒。未設定や未確定のフィールドは `nil` の場合がある。

| 項目 | フィールド |
| --- | --- |
| 動画 | `file`, `width`, `height`, `frame`, `position`, `position_us`, `duration`, `duration_us`, `playing`, `speed`, `hardware`, `hdr`, `cache_bytes` |
| 再生リスト | `index`, `count`, `skipped`, `repeat_mode`, `profile`, `file_at(n)` |
| コマ番号 | `indexing`, `indexed_frames`, `pending_frame` |
| レビュー | `loop_a`, `loop_b`, `loop_active`, `zoom`, `pan_x`, `pan_y`, `marker_count`, `chapter_count`, `marker_at(n)`, `chapter_at(n)` |
| 比較 | `reference`, `reference_frame`, `reference_occurrence`, `compare`（左の割合）, `compare_mode`（wipe / diff）, `compare_gain`（差分表示中だけ 1 / 4 / 16）, `compare_file`, `compare_offset` |
| 音声 | `volume`, `muted`, `audio_track`, `audio_tracks`, `audio_device`, `audio_layout`, `audio_channels`, `audio_rate`, `audio_delay`（ms） |
| 字幕 | `subtitle`, `subtitle_tracks`, `subtitle_text`, `subtitle_delay`（ms） |

`s.file_at(n)` はパス、`s.marker_at(n)` は `position`、`position_us`、`occurrence`、`label` を持つ表、`s.chapter_at(n)` は `position`、`position_us`、`title` を持つ表を返す。番号は1始まり、範囲外は `nil`。同時刻内の出現順 `occurrence` は0始まり。参照用の関数を使えるのはそのコールバック内だけで、後で使う値は個別に保存する。

## イベントと実行範囲

イベントは `open`、`play`、`pause`、`step`、`seek`、`eof`、`compare`、`markers`、`audio`、`subtitle`、`audio-recovered`、`video-recovered`。ハイフンを含む名前は `["audio-recovered"] = function(s) ... end` と書く。イベントは通知専用で戻り値を実行しない。読み込み途中の一覧は未完成の場合がある。独自コマンドを呼び出すときに動画の一覧・マーカー・章を取得する。

Lua 5.4 を有効なスクリプトごとに1つ起動する。メモリ上限は各8 MiB、長いループは2000命令ごとに経過時間を確認し、約10 msで中断する。エラーを起こしたイベントは再読み込みまで無効になる。標準ライブラリの `io`、`os`、`package` は使用できない。組み込み操作には画像や設定の保存も含むため、信頼できるスクリプトだけを有効にする。
