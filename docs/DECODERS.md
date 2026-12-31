# デコーダーと音声出力

動画を開いて **F2 → デコーダー** を選ぶと、現在の映像・音声形式が選択される。たとえば H.264 だけを CPU で再生するには、映像形式を「H.264 / AVC」、映像デコーダーを「CPU」にして「保存」を押す。ほかの映像形式には影響しない。

## 形式ごとの指定

1. 映像形式または音声形式の欄を開く。形式名でもデコーダー名でも検索できる。たとえば `H.265` で HEVC、`aac_fixed` で AAC が見つかる。
2. その下のデコーダー欄から実装を選ぶ。形式欄で別の項目を選んだだけでは再生も設定も変わらない。再生中の形式に対する変更はその場で反映される。「使用中」で実際の動作を確認できる。
3. 次回も使うには「保存」、Ctrl+S（Mac は ⌘S）または `vcat ctl save-settings`。素材や出力先ごとに使い分ける場合は F2 →「プロファイル」で名前を付けて保存できる。

| 指定 | 動作 |
| --- | --- |
| 映像の既定 | 自動で Windows は D3D11VA、Mac は VideoToolbox を試す。「CPU のみ」も選べる |
| 映像の個別指定 | 既定に従う、GPU 優先、CPU、または候補にある CPU 実装を指定する。CPU のスレッド数は自動か 1～32。実際に使う数はデコーダーに依存する |
| 音声の個別指定 | 自動、または同じ形式向けの実装を選ぶ。AAC の `aac` と `aac_fixed`、MP3 の `mp3float` と `mp3` など |
| 既定に戻す | 個別指定を「既定の設定に従う」または「自動」にする。CLI での値は `auto` |

候補は同梱の FFmpeg から取得する。形式によっては実装が1つだけの場合もある。GPU 優先でその機器や素材が対応しないときは CPU での再生を試す。長い GOP では切り替え時に現在のコマを復元する時間がかかる。外部の DirectShow フィルターや DLL を追加する機能はない。

## ミキサー

出力機器、チャンネル配置、音声トラック、遅延と音量は **F2 → 音声**。レートと音色は **F2 → ミキサー** で設定する。

| 項目 | 選択範囲と使い方 |
| --- | --- |
| 出力レート | 自動、44.1、48、88.2、96、176.4、192 kHz。自動はステレオ・5.1・7.1 で 48 kHz、「出力先に合わせる」で機器の形式に従う |
| バッファ | 既定 80 ms。音が途切れる場合は大きくする。CLI と TOML は 20～250 ms で指定できる |
| 左右チャンネル | 標準、左右を入れ替え、左右の平均を両方に出力、左または右だけを両方に出力。多チャンネルでは前方左右に適用 |
| バランス | −100 で左、0 で中央、100 で右。前方左右の片側を減衰させる |
| プリアンプと EQ | 全体のゲイン、低域 200 Hz、中域 1 kHz、高域 4 kHz をそれぞれ ±12 dB。既定はすべて 0 dB。帯域を強く上げて音が割れる場合はプリアンプを下げる |

スライダーをドラッグするか、フォーカス中に矢印キーで微調整する。右端の数値をクリック、またはスライダーをダブルクリックするとその項目だけ元に戻る。「フラットに戻す」はプリアンプと EQ を 0 dB にする。左右の設定は変わらない。

Windows は WASAPI 共有モード、Mac は Core Audio。指定レートは vcat が OS に渡す PCM のレートで、OS や機器による変換が入る場合がある。バッファの値は要求する長さで、実際の遅延は機器にも依存する。排他出力や圧縮音声のパススルーには対応していない。

## CLI と TOML

起動中のプレイヤーに対して以下を実行する。候補一覧の左端は設定キー、右側は選択可能な値。実際に使っている実装は `get video-decoder` などで確認する。

```sh
vcat ctl get decoders
vcat ctl set video.decoders.h264 cpu
vcat ctl set video.threads 2
vcat ctl set audio.decoders.aac aac_fixed
vcat ctl set audio.sample_rate 44100
vcat ctl set audio.stereo swap
vcat ctl set audio.preamp_db -3
vcat ctl set audio.bass_db 3
vcat ctl get decoder
vcat ctl get video-decoder
vcat ctl get audio-decoder
vcat ctl get audio-rate
vcat ctl save-settings
```

同じ設定を [config.toml](../examples/config.toml) に書く場合は、既存の節に項目を追加する。同じ節を重複して作らない。形式名にドットが入る場合は `"acelp.kelvin"` のように引用符で囲む。

```toml
[video]
threads = 2

[video.decoders]
h264 = "cpu"

[audio]
sample_rate = 44100
stereo = "swap"
preamp_db = -3
bass_db = 3

[audio.decoders]
aac = "aac_fixed"
```

[CLI の全項目](CLI.md) · [設定とキーバインド](../README.md)
