use super::*;
use vcat_controls::{CaptionColor, Preference::*};

pub(super) fn playback_steps(cfg: &Config, cx: &Context<Settings>) -> [AnyElement; 2] {
    let speed = cfg.options.speed_step;
    let seek = cfg.options.seek_seconds;
    [
        stepper(
            "速度の変更幅",
            format!("{:.2}×", f64::from(speed) / 100.),
            Command::Set(SpeedStep(speed.saturating_sub(5).max(1))),
            Command::Set(SpeedStep(if speed == 1 { 5 } else { (speed + 5).min(100) })),
            cx,
        ),
        stepper(
            "シークの移動幅",
            format!("{seek} 秒"),
            Command::Set(SeekSeconds((seek - 1).max(1))),
            Command::Set(SeekSeconds((seek + 1).min(600))),
            cx,
        ),
    ]
}

pub(super) fn mixer(cfg: &Config, cx: &Context<Settings>) -> [AnyElement; 4] {
    let options = cfg.options;
    let step = options.volume_step;
    [
        rule(),
        stepper(
            "音量の変更幅",
            format!("{step} %"),
            Command::Set(VolumeStep((step - 1).max(1))),
            Command::Set(VolumeStep((step + 1).min(25))),
            cx,
        ),
        checkbox(
            "音量を変えるとミュートを解除する",
            options.unmute_on_adjust,
            Command::Set(UnmuteOnAdjust(!options.unmute_on_adjust)),
            cx,
        ),
        checkbox(
            "終了時の音量とミュートを記憶する",
            options.remember_volume,
            Command::Set(RememberVolume(!options.remember_volume)),
            cx,
        ),
    ]
}

const COLORS: [(CaptionColor, &str); 4] = [
    (CaptionColor::White, "白"),
    (CaptionColor::Amber, "黄"),
    (CaptionColor::Mint, "ミント"),
    (CaptionColor::Blue, "水色"),
];

impl Settings {
    pub(super) fn captions(&self, cfg: &Config, cx: &Context<Self>) -> [AnyElement; 2] {
        let n = cfg.options.lines;
        let text = COLORS
            .iter()
            .find(|(c, _)| *c == cfg.options.color)
            .unwrap()
            .1;
        [
            stepper(
                "下欄の行数",
                format!("{n} 行"),
                Command::Set(Lines((n - 1).max(1))),
                Command::Set(Lines((n + 1).min(4))),
                cx,
            ),
            self.combo(
                "caption-color",
                "下欄の文字色",
                text.into(),
                |v| {
                    COLORS
                        .into_iter()
                        .map(|(c, label)| {
                            (
                                label.into(),
                                c == v.cfg().options.color,
                                Command::Set(Color(c)),
                            )
                        })
                        .collect()
                },
                cx,
            ),
        ]
    }

    pub(super) fn interface(&self, cfg: &Config, cx: &Context<Self>) -> Vec<AnyElement> {
        let o = cfg.options;
        let width = |w| match w {
            0 => "自動".to_owned(),
            _ => format!("{w} px"),
        };
        let delay = |ms| match ms {
            0 => "常に表示".to_owned(),
            _ => format!("{} 秒後に隠す", f64::from(ms) / 1000.),
        };
        let mut items = vec![
            self.combo(
                "window-width",
                "起動時の幅",
                width(o.window_width),
                move |v| {
                    [0, 640, 800, 960, 1120, 1280, 1600, 1920, 2560]
                        .map(|w| {
                            (
                                width(w),
                                w == v.cfg().options.window_width,
                                Command::Set(WindowWidth(w)),
                            )
                        })
                        .into()
                },
                cx,
            ),
            checkbox(
                "タイトルにフルパスを表示する",
                o.full_path,
                Command::Set(FullPath(!o.full_path)),
                cx,
            ),
            rule(),
            self.combo(
                "hide-after",
                "全画面の操作欄",
                delay(o.hide_after_ms),
                move |v| {
                    [0, 1000, 1500, 2300, 3000, 5000, 10000]
                        .map(|ms| {
                            (
                                delay(ms),
                                ms == v.cfg().options.hide_after_ms,
                                Command::Set(HideAfter(ms)),
                            )
                        })
                        .into()
                },
                cx,
            ),
            checkbox(
                "シークバーにプレビューを表示する",
                o.preview,
                Command::Set(Preview(!o.preview)),
                cx,
            ),
        ];
        if o.preview {
            let ms = o.preview_delay_ms;
            items.push(stepper(
                "表示までの時間",
                format!("{ms} ms"),
                Command::Set(PreviewDelay(ms.saturating_sub(25))),
                Command::Set(PreviewDelay((ms + 25).min(2000))),
                cx,
            ));
        }
        items
    }
}
