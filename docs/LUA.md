# vcat の Lua プラグイン

設定ファイルと同じ場所に `plugins` フォルダを作り、[compare.lua](../examples/compare.lua) を置く。既存の TOML に次の指定を追加して vcat を起動する。

```toml
[plugins]
enabled = ["compare"]

[keybinds]
"ctrl+j" = "plugin diffnext -2"
"ctrl+k" = "plugin align 1"
```

`vcat ctl plugin diffnext -2` はリストの次の動画と比較し、その動画を2コマ戻して差分を表示する。`vcat ctl plugin align 1` は参照動画を1コマ進める。

## コマンドの定義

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
- 再帰的な `plugin`、`plugins reload`、`quit` は返せない。
- `vcat ctl get plugin-commands` は登録済みのコマンド名を1行ずつ返す。`vcat ctl plugins reload` は有効化済みのファイルをすべて読み直し、成功時だけ入れ替える。成功すると Lua のローカル変数も初期化される。`enabled` 一覧の変更は次の起動時に反映する。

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
