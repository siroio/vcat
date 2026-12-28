use super::*;
use gpui::{AnyElement, Div};
use vcat_controls::{Repeat, Track};

fn row() -> Div {
    div()
        .flex()
        .w_full()
        .flex_none()
        .min_h(px(44.))
        .gap(px(6.))
        .items_center()
        .border_b_1()
        .border_color(rgb(0x282f3a))
}

fn label(text: &'static str) -> Div {
    div().flex_1().min_w_0().child(text)
}

fn choice(
    title: &'static str,
    value: impl Into<String>,
    cmd: Command,
    active: bool,
    cx: &mut Context<View>,
) -> AnyElement {
    row()
        .child(label(title))
        .child(
            div()
                .id(title)
                .cursor_pointer()
                .rounded(px(7.))
                .px(px(12.))
                .py(px(6.))
                .text_color(rgb(if active { ACCENT } else { 0xcad3df }))
                .bg(rgb(if active { 0x1b3936 } else { 0x252d3b }))
                .hover(|s| s.bg(rgb(0x334450)))
                .on_click(cx.listener(move |v, _, _, _| v.player.command(cmd.clone())))
                .child(value.into()),
        )
        .into_any_element()
}

fn stepper(
    title: &'static str,
    value: String,
    down: Command,
    up: Command,
    cx: &mut Context<View>,
) -> AnyElement {
    let mut container = row().child(label(title));
    for (id, cmd, text) in [(0usize, down, "−"), (1, up, "+")] {
        if id == 1 {
            container = container.child(
                div()
                    .w(px(76.))
                    .font_family("Consolas")
                    .text_color(rgb(ACCENT))
                    .text_center()
                    .child(value.clone()),
            );
        }
        container = container.child(
            div()
                .id((title, id))
                .cursor_pointer()
                .w(px(28.))
                .h(px(28.))
                .rounded(px(7.))
                .bg(rgb(0x252d3b))
                .hover(|s| s.bg(rgb(0x354357)))
                .flex()
                .justify_center()
                .items_center()
                .text_size(px(17.))
                .child(text)
                .on_click(cx.listener(move |v, _, _, _| v.player.command(cmd.clone()))),
        );
    }
    container.into_any_element()
}

fn switch(title: &'static str, state: bool, cmd: Command, cx: &mut Context<View>) -> AnyElement {
    choice(title, if state { "オン" } else { "オフ" }, cmd, state, cx)
}

fn note(text: &str) -> AnyElement {
    div()
        .w_full()
        .py(px(10.))
        .text_size(px(12.))
        .line_height(px(19.))
        .text_color(rgb(MUTED))
        .child(text.to_string())
        .into_any_element()
}

fn tracks(
    items: &mut Vec<AnyElement>,
    labels: &[String],
    current: usize,
    mode: Track,
    sub: bool,
    cx: &mut Context<View>,
) {
    let command = if sub {
        Command::Subtitle
    } else {
        Command::AudioTrack
    };
    for (i, name, t) in [(0, "自動選択", Track::Auto), (1, "オフ", Track::Off)]
        .into_iter()
        .chain(
            labels
                .iter()
                .enumerate()
                .map(|(i, s)| (i + 2, s.as_str(), Track::Number(i + 1))),
        )
    {
        let actual = matches!(t, Track::Number(n) if n == current);
        let selected = mode == t;
        let number = if i < 2 {
            String::new()
        } else {
            format!("{}   ", i - 1)
        };
        items.push(
            div()
                .id(("track", i))
                .flex()
                .items_center()
                .w_full()
                .h(px(35.))
                .flex_none()
                .rounded(px(6.))
                .px(px(10.))
                .cursor_pointer()
                .bg(rgb(if selected { 0x1b3936 } else { 0x1c222e }))
                .text_color(rgb(if selected || actual { ACCENT } else { 0xc6cfdc }))
                .hover(|s| s.bg(rgb(0x304052)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("{number}{name}")),
                )
                .when(actual, |s| s.child("再生中"))
                .on_click(cx.listener(move |v, _, _, _| v.player.command(command(t))))
                .into_any_element(),
        );
    }
}

impl View {
    pub(super) fn settings_panel(&self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.state;
        let cfg = state.settings.as_deref().unwrap_or(&self.config);
        let mut tabs = div().flex().w_full().flex_none().gap(px(5.));
        for (i, title) in ["再生", "映像", "音声", "字幕"].into_iter().enumerate() {
            let selected = i == self.page;
            tabs = tabs.child(
                div()
                    .id(("settings-tab", i))
                    .flex_1()
                    .py(px(7.))
                    .text_center()
                    .rounded(px(7.))
                    .cursor_pointer()
                    .bg(rgb(if selected { ACCENT } else { 0x252d3b }))
                    .text_color(rgb(if selected { 0x0a2523 } else { 0xdce5ef }))
                    .hover(move |s| s.bg(rgb(if selected { 0xbef5e7 } else { 0x364456 })))
                    .child(title)
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.page = i;
                        cx.notify();
                    })),
            );
        }
        let mut items = Vec::new();
        match self.page {
            0 => {
                items.push(stepper(
                    "再生速度",
                    format!("{:.2}×", f64::from(cfg.speed) / 100.),
                    Command::SpeedDown,
                    Command::SpeedUp,
                    cx,
                ));
                items.push(choice(
                    "標準速度",
                    "1.00× に戻す",
                    Command::Speed(100),
                    false,
                    cx,
                ));
                items.push(switch(
                    "開いたら再生",
                    cfg.autoplay,
                    Command::Autoplay(!cfg.autoplay),
                    cx,
                ));
                items.push(switch(
                    "次の動画を自動再生",
                    cfg.auto_next,
                    Command::AutoNext(!cfg.auto_next),
                    cx,
                ));
                let (title, next) = match cfg.repeat {
                    Repeat::Off => ("オフ", Repeat::One),
                    Repeat::One => ("1 本", Repeat::All),
                    Repeat::All => ("リスト", Repeat::Off),
                };
                items.push(choice(
                    "リピート",
                    title,
                    Command::Repeat(next),
                    cfg.repeat != Repeat::Off,
                    cx,
                ));
                items.push(switch(
                    "前回の位置から再開",
                    cfg.resume,
                    Command::Resume(!cfg.resume),
                    cx,
                ));
                items.push(note("速度は [ と ] で調整、0 で標準に戻します。再生位置は動画の切り替え時と終了時に記録します。"));
            }
            1 => {
                items.push(switch(
                    "ハードウェアデコード",
                    cfg.hwdec,
                    Command::Hwdec(!cfg.hwdec),
                    cx,
                ));
                items.push(note(
                    "デコーダーの変更は次に動画を開いたときに反映されます。",
                ));
                items.push(choice(
                    "HDR → SDR",
                    if cfg.tone_mapping { "自動" } else { "オフ" },
                    Command::ToneMapping(!cfg.tone_mapping),
                    cfg.tone_mapping,
                    cx,
                ));
                items.push(switch(
                    "対応画面で HDR10 出力",
                    cfg.native_hdr,
                    Command::NativeHdr(!cfg.native_hdr),
                    cx,
                ));
                let cap = cfg.frame_limit_mib;
                items.push(stepper(
                    "履歴の上限",
                    format!("{cap} MiB"),
                    Command::CacheLimit(cap.saturating_sub(32)),
                    Command::CacheLimit(cap.saturating_add(32).min(usize::MAX / 1048576)),
                    cx,
                ));
                let gpu = state.gpu.map_or("取得不可".to_owned(), |m| {
                    format!(
                        "{} / {} MiB",
                        m.usage_bytes / 1048576,
                        m.budget_bytes / 1048576
                    )
                });
                items.push(note(&format!(
                    "現在の映像　{} × {}  {}  {} → {}\n履歴　{:.1} MiB\nGPU 使用量 / 予算　{gpu}",
                    state.size.0,
                    state.size.1,
                    if state.hardware { "D3D11VA" } else { "CPU" },
                    state.hdr.to_uppercase(),
                    if state.native_hdr_active {
                        "HDR10"
                    } else {
                        "SDR"
                    },
                    state.cache as f64 / 1048576.
                )));
            }
            2 => {
                items.push(stepper(
                    "音量",
                    format!("{}%", cfg.volume),
                    Command::VolumeDown,
                    Command::VolumeUp,
                    cx,
                ));
                items.push(switch("ミュート", cfg.muted, Command::Mute, cx));
                items.push(stepper(
                    "音声の遅延",
                    format!("{:+} ms", cfg.audio_delay),
                    Command::AudioDelay((cfg.audio_delay - 50).max(-600000)),
                    Command::AudioDelay((cfg.audio_delay + 50).min(600000)),
                    cx,
                ));
                items.push(note("音声トラック　 A で切り替え"));
                tracks(
                    &mut items,
                    &state.audio_labels,
                    state.audio_track,
                    cfg.audio_track,
                    false,
                    cx,
                );
            }
            _ => {
                items.push(stepper(
                    "字幕の遅延",
                    format!("{:+} ms", cfg.subtitle_delay),
                    Command::SubtitleDelay((cfg.subtitle_delay - 100).max(-600000)),
                    Command::SubtitleDelay((cfg.subtitle_delay + 100).min(600000)),
                    cx,
                ));
                items.push(stepper(
                    "文字サイズ",
                    format!("{} px", cfg.subtitle_size),
                    Command::SubtitleSize((cfg.subtitle_size - 2).max(12)),
                    Command::SubtitleSize((cfg.subtitle_size + 2).min(64)),
                    cx,
                ));
                items.push(
                    div()
                        .id("add-subtitle")
                        .mt(px(10.))
                        .py(px(9.))
                        .rounded(px(7.))
                        .bg(rgb(0x252d3b))
                        .hover(|s| s.bg(rgb(0x344354)))
                        .cursor_pointer()
                        .text_center()
                        .child("＋  字幕ファイルを追加")
                        .on_click(cx.listener(|_, _, _, cx| pick(cx, false, true)))
                        .into_any_element(),
                );
                items.push(note("字幕トラック　 S で切り替え"));
                tracks(
                    &mut items,
                    &state.sub_labels,
                    state.subtitle,
                    cfg.subtitle_track,
                    true,
                    cx,
                );
            }
        }
        div()
            .w(px(width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(18.))
            .bg(rgb(0x161b24))
            .border_l_1()
            .border_color(rgb(0x2c3848))
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(18.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("設定"),
                    )
                    .child(
                        div()
                            .id("close-settings")
                            .cursor_pointer()
                            .text_color(rgb(MUTED))
                            .hover(|s| s.text_color(rgb(ACCENT)))
                            .px(px(5.))
                            .text_size(px(20.))
                            .child("×")
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.panel = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(tabs)
            .child(
                div()
                    .id(("settings-body", self.page))
                    .overflow_y_scroll()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(items),
            )
            .when(!state.error.is_empty(), |s| {
                s.child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(0xff9e93))
                        .truncate()
                        .child(state.error.clone()),
                )
            })
            .child(
                div()
                    .id("save-settings")
                    .w_full()
                    .flex_none()
                    .py(px(10.))
                    .cursor_pointer()
                    .rounded(px(8.))
                    .bg(rgb(0x1a3c39))
                    .text_center()
                    .text_color(rgb(ACCENT))
                    .hover(|s| s.bg(rgb(0x24514c)))
                    .child(if state.saved {
                        "保存しました"
                    } else {
                        "設定を保存"
                    })
                    .on_click(cx.listener(|v, _, _, _| v.player.command(Command::SaveSettings))),
            )
            .into_any_element()
    }
}
