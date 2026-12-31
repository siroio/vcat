//! The inspector is a separate GPUI window. It issues the same player commands
//! as the transport and CLI. Opening it never resizes the video surface.
mod inputs;
mod plugins;

use super::{Source, View, icons::Icon, pick, theme::*, title_options};
use gpui::{
    AnyElement, Bounds, Context, Div, Entity, FocusHandle, KeyDownEvent, Role, ScrollHandle,
    Window, WindowBounds, WindowControlArea, WindowOptions, div, point, prelude::*, px, rgb, size,
};
use inputs::Editor;
use vcat_controls::{AudioLayout, Command, Config, Repeat, Track};
use vcat_controls::{Device, InputAction};

#[cfg(windows)]
const SYSTEM_OUTPUT: &str = "Windows の既定のデバイス";
#[cfg(target_os = "macos")]
const SYSTEM_OUTPUT: &str = "システムの既定のデバイス";

const KEYS: usize = 4;
const PROFILES: usize = 5;
const PLUGINS: usize = 6;
// Leave the entire playback page visible, including the resume privacy note.
const MIN_HEIGHT: f32 = 282.;
const PAGES: [&str; 7] = [
    "再生",
    "映像",
    "音声",
    "字幕",
    "操作",
    "プロファイル",
    "プラグイン",
];

pub(super) struct Settings {
    owner: Entity<View>,
    focus: FocusHandle,
    scroll: [ScrollHandle; PAGES.len()],
    devices: Outputs,
    expanded: Option<Choice>,
    editor: Editor,
    plugins: plugins::Manager,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Speed,
    VideoInfo,
    Output,
    Audio,
    Subtitle,
}
#[derive(Default)]
enum Outputs {
    #[default]
    Unrequested,
    Loading,
    Ready(Vec<(String, String)>),
    Failed(String),
}

impl View {
    pub(super) fn show_settings(&mut self, page: Option<usize>, cx: &mut Context<Self>) {
        self.page = page;
        cx.notify();
        if let Some(handle) = self.preferences.take()
            && handle
                .update(cx, |_, window, cx| {
                    if page.is_some() {
                        window.activate_window();
                        cx.notify();
                    } else {
                        window.remove_window();
                    }
                })
                .is_ok()
        {
            if page.is_some() {
                self.preferences = Some(handle);
            }
            return;
        }
        if page.is_none() || self.opening {
            return;
        }
        self.opening = true;
        let owner = cx.entity();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                self.display,
                size(px(424.), px(MIN_HEIGHT)),
                cx,
            ))),
            window_min_size: Some(size(px(394.), px(MIN_HEIGHT))),
            display_id: self.display,
            titlebar: title_options("環境設定 - vcat"),
            ..Default::default()
        };
        let opening = cx.open_window(options, move |window, cx| {
            cx.new(|cx| {
                let focus = cx.focus_handle();
                focus.focus(window, cx);
                cx.observe(&owner, |_, _, cx| cx.notify()).detach();
                Settings {
                    owner,
                    focus,
                    scroll: Default::default(),
                    devices: Outputs::default(),
                    expanded: None,
                    editor: Editor::new(cx),
                    plugins: plugins::Manager::default(),
                }
            })
        });
        cx.spawn(async move |this, cx| {
            let ready = opening.await;
            let _ = this.update(cx, |v, cx| {
                v.opening = false;
                match ready {
                    Ok(handle) if v.page.is_some() => v.preferences = Some(handle),
                    Ok(handle) => {
                        let _ = handle.update(cx, |_, w, _| w.remove_window());
                    }
                    Err(err) => {
                        v.page = None;
                        diagnostic!("Settings: {err}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Settings {
    fn pick_list(
        &self,
        kind: Choice,
        label: &'static str,
        name: String,
        cx: &Context<Self>,
    ) -> AnyElement {
        let open = self.expanded == Some(kind);
        setting(
            label,
            button(label, label)
                .h(px(23.))
                .flex_1()
                .min_w_0()
                .aria_expanded(open)
                .bg(rgb(INSET))
                .border_1()
                .border_color(rgb(if open { ACCENT } else { OUTLINE }))
                .px(px(10.))
                .gap(px(8.))
                .tooltip(tooltip(name.clone()))
                .child(div().min_w_0().flex_1().truncate().child(name))
                .child(if open { Icon::Up } else { Icon::Down }.draw(16., MUTED))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.expanded = (!open).then_some(kind);
                    if !open && kind == Choice::Output {
                        s.refresh_outputs(cx);
                    }
                    cx.notify();
                })),
        )
    }
    fn refresh_outputs(&mut self, cx: &mut Context<Self>) {
        if matches!(self.devices, Outputs::Loading) {
            return;
        }
        self.devices = Outputs::Loading;
        let query = cx
            .background_executor()
            .spawn(async { crate::audio::output_devices() });
        cx.spawn(async move |this, cx| {
            let result = query.await;
            let _ = this.update(cx, |s, cx| {
                s.devices = match result {
                    Ok(outputs) => Outputs::Ready(outputs),
                    Err(e) => Outputs::Failed(e),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn command(&self, cmd: Command, cx: &Context<Self>) {
        self.owner.read(cx).player.command(cmd);
    }

    fn select(&mut self, page: usize, cx: &mut Context<Self>) {
        self.expanded = None;
        self.owner.update(cx, |v, cx| {
            v.page = Some(page);
            cx.notify();
        });
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.is_held {
            return;
        }
        let page = self.owner.read(cx).page.unwrap_or(0);
        let count = PAGES.len();
        if self.editor_key(event, cx) {
            return;
        }
        if page == PLUGINS
            && matches!(event.keystroke.key.as_str(), "esc" | "escape")
            && self.plugin_back(cx)
        {
            return;
        }
        let chord = super::input::chord(&event.keystroke.key, event.keystroke.modifiers);
        let action = self
            .owner
            .read(cx)
            .cfg()
            .input(Device::Keyboard, &chord)
            .map(|b| &b.action);
        match action {
            Some(InputAction::Settings | InputAction::Command(Command::Settings(None))) => {
                window.remove_window();
                return;
            }
            Some(InputAction::Command(Command::Settings(Some(page)))) => {
                self.select(*page, cx);
                return;
            }
            _ => (),
        }
        match event.keystroke.key.as_str() {
            "esc" | "escape" if self.expanded.take().is_some() => cx.notify(),
            "esc" | "escape" => window.remove_window(),
            "tab" if event.keystroke.modifiers.shift => self.select((page + count - 1) % count, cx),
            "tab" | "down" | "right" => self.select((page + 1) % count, cx),
            "up" | "left" => self.select((page + count - 1) % count, cx),
            key @ ("pageup" | "pagedown" | "home" | "end") => {
                let scroll = &self.scroll[page];
                let bottom = -scroll.max_offset().y;
                let step = (scroll.bounds().size.height - px(40.)).max(px(40.));
                let y = match key {
                    "home" => px(0.),
                    "end" => bottom,
                    "pageup" => scroll.offset().y + step,
                    _ => scroll.offset().y - step,
                };
                scroll.set_offset(point(px(0.), y.clamp(bottom, px(0.))));
                cx.notify();
            }
            _ if matches!(action, Some(InputAction::Command(Command::Toggle)))
                && self.owner.read(cx).state.size.0 > 0 =>
            {
                self.command(Command::Toggle, cx)
            }
            _ => {}
        }
    }

    fn navigation(&self, page: usize, cx: &mut Context<Self>) -> Div {
        let mut tabs = row().h(px(28.)).w_full();
        for (i, title) in PAGES.into_iter().enumerate() {
            tabs = tabs.child(
                tab(("page", i), title, page == i)
                    .on_click(cx.listener(move |s, _, _, cx| s.select(i, cx))),
            );
        }
        tabs.child(
            div()
                .flex_1()
                .h_full()
                .border_b_1()
                .border_color(rgb(OUTLINE)),
        )
    }
}

const LABEL_WIDTH: f32 = 108.;

fn setting(label: &'static str, control: impl IntoElement) -> AnyElement {
    row()
        .w_full()
        .h(px(28.))
        .child(
            div()
                .w(px(LABEL_WIDTH))
                .flex_none()
                .text_color(rgb(SUBTLE))
                .child(label),
        )
        .child(control)
        .into_any_element()
}

fn rule() -> AnyElement {
    div()
        .w_full()
        .h(px(1.))
        .my(px(6.))
        .flex_none()
        .bg(rgb(RULE))
        .into_any_element()
}

fn note(text: impl Into<String>) -> AnyElement {
    hint(text).into_any_element()
}

fn hint(text: impl Into<String>) -> Div {
    div()
        .w_full()
        .flex_none()
        .text_size(px(12.))
        .line_height(px(17.))
        .text_color(rgb(MUTED))
        .child(text.into())
}

fn checkbox(title: &'static str, on: bool, command: Command, cx: &Context<Settings>) -> AnyElement {
    row()
        .w_full()
        .h(px(25.))
        .child(
            button_base(title, title)
                .role(Role::CheckBox)
                .aria_toggled(on.into())
                .gap(px(7.))
                .h_full()
                .pr(px(6.))
                .group("checkbox")
                .child(
                    centered()
                        .size(px(14.))
                        .rounded(px(2.))
                        .border_1()
                        .border_color(rgb(if on { OUTLINE } else { 0x65676b }))
                        .bg(rgb(INSET))
                        .group_hover("checkbox", |s| s.border_color(rgb(MUTED)))
                        .when(on, |s| s.child(Icon::Check.draw(14., TEXT))),
                )
                .child(title)
                .on_click(cx.listener(move |s, _, _, cx| s.command(command.clone(), cx))),
        )
        .into_any_element()
}

fn stepper(
    title: &'static str,
    value: String,
    down: Command,
    up: Command,
    cx: &Context<Settings>,
) -> AnyElement {
    stepper_with_value(
        title,
        number(13.)
            .min_w(px(80.))
            .px(px(5.))
            .text_center()
            .child(value),
        down,
        up,
        cx,
    )
}

fn stepper_with_value(
    title: &'static str,
    value: impl IntoElement,
    down: Command,
    up: Command,
    cx: &Context<Settings>,
) -> AnyElement {
    let key = |id: usize, icon: Icon, command: Command| {
        button((title, id), if id == 0 { "減らす" } else { "増やす" })
            .w(px(23.))
            .h_full()
            .rounded_none()
            .bg(rgb(CONTROL))
            .child(icon.draw(14., TEXT))
            .on_click(cx.listener(move |s, _, _, cx| s.command(command.clone(), cx)))
    };
    setting(
        title,
        row()
            .h(px(23.))
            .bg(rgb(INSET))
            .border_1()
            .border_color(rgb(OUTLINE))
            .rounded(px(2.))
            .child(key(0, Icon::Minus, down))
            .child(value)
            .child(key(1, Icon::Plus, up)),
    )
}

fn radios(
    id: &'static str,
    values: impl IntoIterator<Item = (&'static str, bool, Command)>,
    cx: &Context<Settings>,
) -> Div {
    let mut options = row().gap(px(6.));
    for (i, (label, on, cmd)) in values.into_iter().enumerate() {
        options = options.child(
            button((id, i), label)
                .role(Role::RadioButton)
                .aria_toggled(on.into())
                .h(px(23.))
                .pr(px(5.))
                .gap(px(5.))
                .child(
                    centered()
                        .size(px(14.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(if on { OUTLINE } else { 0x65676b }))
                        .bg(rgb(INSET))
                        .when(on, |s| {
                            s.child(div().size(px(6.)).rounded_full().bg(rgb(TEXT)))
                        }),
                )
                .child(label)
                .on_click(cx.listener(move |s, _, _, cx| s.command(cmd.clone(), cx))),
        );
    }
    options
}

fn playback(cfg: &Config, open: bool, cx: &Context<Settings>) -> Vec<AnyElement> {
    let modes = [
        ("なし", Repeat::Off),
        ("1本", Repeat::One),
        ("リスト全体", Repeat::All),
    ];
    let mut items = vec![stepper_with_value(
        "再生速度",
        button("speed-choices", "再生速度を選択")
            .w(px(80.))
            .h_full()
            .gap(px(4.))
            .aria_expanded(open)
            .child(number(13.).child(format!("{:.2}×", f64::from(cfg.speed) / 100.)))
            .child(if open { Icon::Up } else { Icon::Down }.draw(12., MUTED))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.expanded = (!open).then_some(Choice::Speed);
                cx.notify();
            })),
        Command::SpeedDown,
        Command::SpeedUp,
        cx,
    )];
    if open {
        let mut choices = row().w_full().h(px(27.)).gap(px(1.));
        for speed in [50, 75, 100, 125, 150, 200] {
            let text = format!("{}×", f64::from(speed) / 100.);
            choices = choices.child(
                button(("preset", speed as usize), "再生速度")
                    .aria_label(text.clone())
                    .flex_1()
                    .h(px(22.))
                    .font_family(MONO)
                    .bg(rgb(if speed == cfg.speed { SELECTED } else { INSET }))
                    .child(text)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.expanded = None;
                        s.command(Command::Speed(speed), cx);
                        cx.notify();
                    })),
            );
        }
        items.push(choices.into_any_element());
    }
    items.extend([
        setting(
            "リピート",
            radios(
                "loop-mode",
                modes.map(|(name, m)| (name, cfg.repeat == m, Command::Repeat(m))),
                cx,
            ),
        ),
        rule(),
        checkbox(
            "ファイルを開いたら再生する",
            cfg.autoplay,
            Command::Autoplay(!cfg.autoplay),
            cx,
        ),
        checkbox(
            "続けて次の動画を再生する",
            cfg.auto_next,
            Command::AutoNext(!cfg.auto_next),
            cx,
        ),
        checkbox(
            "前回の位置から再開する",
            cfg.resume,
            Command::Resume(!cfg.resume),
            cx,
        ),
        hint("動画のパスと再生位置をこの PC に最大200件保存します。")
            .pl(px(21.))
            .into_any_element(),
    ]);
    items
}

fn info(name: &'static str, value: impl Into<String>) -> Div {
    row()
        .w_full()
        .justify_between()
        .h(px(21.))
        .text_size(px(13.))
        .text_color(rgb(MUTED))
        .child(name)
        .child(number(13.).text_color(rgb(SUBTLE)).child(value.into()))
}

fn video(owner: &View, open: bool, cx: &Context<Settings>) -> Vec<AnyElement> {
    let cfg = owner.cfg();
    let state = &owner.state;
    let limit = cfg.frame_limit_mib;
    let mut items = vec![
        checkbox(
            "ハードウェアデコードを使う（次の動画から）",
            cfg.hwdec,
            Command::Hwdec(!cfg.hwdec),
            cx,
        ),
        checkbox(
            "HDR を自動で SDR に変換",
            cfg.tone_mapping,
            Command::ToneMapping(!cfg.tone_mapping),
            cx,
        ),
        checkbox(
            if cfg!(target_os = "macos") {
                "対応ディスプレイに EDR で出力"
            } else {
                "対応ディスプレイに HDR10 で出力"
            },
            cfg.native_hdr,
            Command::NativeHdr(!cfg.native_hdr),
            cx,
        ),
        rule(),
        stepper(
            "逆送りの速さ",
            format!("{} コマ/秒", cfg.backstep_rate),
            Command::BackstepRate((cfg.backstep_rate - 1).max(1)),
            Command::BackstepRate((cfg.backstep_rate + 1).min(1000)),
            cx,
        ),
        stepper(
            "コマ履歴の上限",
            format!("{limit} MiB"),
            Command::CacheLimit(limit.saturating_sub(32)),
            Command::CacheLimit(limit.saturating_add(32).min(usize::MAX / 1048576)),
            cx,
        ),
    ];
    if limit == 0 {
        items.push(
            hint("コマを戻すたびに再デコードします。")
                .pl(px(LABEL_WIDTH))
                .into_any_element(),
        );
    }
    if state.size.0 > 0 {
        items.push(rule());
        items.push(
            button("video-details", "映像と GPU の情報")
                .w_full()
                .h(px(25.))
                .gap(px(7.))
                .justify_start()
                .child(if open { Icon::Down } else { Icon::Right }.draw(15., MUTED))
                .child("映像情報")
                .aria_expanded(open)
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.expanded = (!open).then_some(Choice::VideoInfo);
                    cx.notify();
                }))
                .into_any_element(),
        );
        if !open {
            return items;
        }
        let gpu = state.gpu.map_or("—".to_owned(), |m| {
            format!(
                "{} / {} MiB",
                m.usage_bytes / 1048576,
                m.budget_bytes / 1048576
            )
        });
        let decoder = match (state.hardware, cfg!(target_os = "macos")) {
            (false, _) => "CPU",
            (true, true) => "VideoToolbox",
            (true, false) => "D3D11VA",
        };
        let out = if state.native_hdr_active {
            if cfg!(target_os = "macos") {
                "EDR"
            } else {
                "HDR10"
            }
        } else {
            "SDR"
        };
        items.push(
            div()
                .mt(px(2.))
                .w_full()
                .px(px(14.))
                .py(px(9.))
                .rounded(px(1.))
                .bg(rgb(BG))
                .flex_none()
                .child(info(
                    "映像",
                    format!("{} × {}    {decoder}", state.size.0, state.size.1),
                ))
                .child(info(
                    "入力 → 出力",
                    format!("{} → {out}", state.hdr.to_uppercase()),
                ))
                .child(info(
                    "コマ履歴",
                    format!("{:.1} MiB", state.cache as f64 / 1048576.),
                ))
                .child(info("GPU 使用量 / 予算", gpu))
                .into_any_element(),
        );
    }
    items
}

fn output_choices(
    settings: &Settings,
    selected: Option<&str>,
    cx: &Context<Settings>,
) -> Vec<AnyElement> {
    let devices = &settings.devices;
    let loading = matches!(devices, Outputs::Loading);
    let name = match (selected, devices) {
        (None, _) => SYSTEM_OUTPUT,
        (Some(selected), Outputs::Ready(list)) => list
            .iter()
            .find(|(id, _)| id == selected)
            .map_or("デバイスが見つかりません", |(_, name)| {
                name.as_str()
            }),
        (Some(_), Outputs::Failed(_)) => "取得できませんでした",
        _ => "取得中…",
    };
    let mut items = vec![settings.pick_list(Choice::Output, "出力デバイス", name.to_owned(), cx)];
    if settings.expanded != Some(Choice::Output) {
        return items;
    }
    let mut add = |i, id: Option<String>, name: String| {
        let on = selected == id.as_deref();
        items.push(
            button(("audio-device", i), "音声出力先を選択")
                .aria_label(name.clone())
                .w_full()
                .h(px(25.))
                .justify_start()
                .px(px(8.))
                .mb(px(1.))
                .gap(px(9.))
                .bg(rgb(if on { SELECTED } else { BG }))
                .tooltip(tooltip(name.clone()))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .when(on, |s| s.child(Icon::Check.draw(15., ACCENT)))
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.expanded = None;
                    s.command(Command::AudioDevice(id.clone()), cx);
                    cx.notify();
                }))
                .into_any_element(),
        );
    };
    add(0usize, None, SYSTEM_OUTPUT.into());
    match devices {
        Outputs::Ready(outputs) => {
            for (i, (id, name)) in outputs.iter().enumerate() {
                add(i + 1, Some(id.clone()), name.clone());
            }
            if selected.is_some_and(|s| !outputs.iter().any(|(id, _)| id == s)) {
                items.push(note(
                    "保存した出力先が見つかりません。デバイスを選び直してください。",
                ));
            }
        }
        Outputs::Failed(e) => items.push(note(e.clone())),
        _ => {}
    }
    items.push(
        row()
            .w_full()
            .justify_end()
            .py(px(5.))
            .child(
                button("refresh-devices", "音声出力先を再取得")
                    .h(px(28.))
                    .px(px(11.))
                    .bg(rgb(RULE))
                    .child(if loading {
                        "取得中…"
                    } else {
                        "一覧を更新"
                    })
                    .on_click(cx.listener(|s, _, _, cx| s.refresh_outputs(cx))),
            )
            .into_any_element(),
    );
    items
}

fn output_layout(owner: &View, cx: &Context<Settings>) -> AnyElement {
    use AudioLayout::*;
    let mut choices = row()
        .flex_1()
        .h(px(23.))
        .gap(px(1.))
        .rounded(px(2.))
        .bg(rgb(INSET));
    for (label, layout) in [
        ("ステレオ", Stereo),
        ("5.1", Surround51),
        ("7.1", Surround71),
        ("出力先に合わせる", Native),
    ] {
        let active = owner.cfg().audio_layout == layout;
        let mut tip = if layout == Native {
            "出力先のチャンネル数とサンプルレートを使用".to_owned()
        } else {
            format!("{label} / 48 kHz")
        };
        if active && owner.state.audio {
            let (channels, rate) = owner.state.audio_format;
            tip.push_str(&format!(
                "　現在 {channels} ch / {} kHz",
                rate as f64 / 1000.
            ));
        }
        choices = choices.child(
            button(layout.name(), label)
                .role(Role::RadioButton)
                .aria_toggled(active.into())
                .flex_grow(1.)
                .h_full()
                .px(px(4.))
                .when(active, |s| s.bg(rgb(SELECTED)).text_color(rgb(ACCENT)))
                .child(label)
                .tooltip(tooltip(tip))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if !active {
                        s.command(Command::AudioLayout(layout), cx);
                    }
                })),
        );
    }
    setting("出力形式", choices)
}

fn tracks(owner: &View, sub: bool, settings: &Settings, cx: &Context<Settings>) -> Vec<AnyElement> {
    let cfg = owner.cfg();
    let state = &owner.state;
    let (current, mode, labels, delay) = if sub {
        (
            state.subtitle,
            cfg.subtitle_track,
            &state.sub_labels,
            cfg.subtitle_delay,
        )
    } else {
        (
            state.audio_track,
            cfg.audio_track,
            &state.audio_labels,
            cfg.audio_delay,
        )
    };
    let mut items = if sub {
        vec![stepper(
            "下欄の文字サイズ",
            format!("{} px", cfg.subtitle_size),
            Command::SubtitleSize((cfg.subtitle_size - 2).max(12)),
            Command::SubtitleSize((cfg.subtitle_size + 2).min(64)),
            cx,
        )]
    } else {
        vec![
            row()
                .w_full()
                .h(px(28.))
                .child(div().flex_1().child(stepper(
                    "音量",
                    format!("{} %", cfg.volume),
                    Command::VolumeDown,
                    Command::VolumeUp,
                    cx,
                )))
                .child(
                    div()
                        .w(px(92.))
                        .child(checkbox("ミュート", cfg.muted, Command::Mute, cx)),
                )
                .into_any_element(),
        ]
    };
    if !sub && state.audio {
        let mut meter = div()
            .flex_none()
            .h(px(12.))
            .w_full()
            .flex()
            .flex_col()
            .gap(px(2.));
        for peak in state.peaks {
            let fraction = super::transport::meter_fraction(peak);
            meter = meter.child(
                div()
                    .w_full()
                    .h(px(3.))
                    .rounded(px(1.))
                    .bg(rgb(INSET))
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(fraction))
                            .bg(rgb(if peak > 0.96 { ERROR } else { SIGNAL })),
                    ),
            );
        }
        items.insert(1, meter.into_any_element());
    }
    let (title, delta, adjust) = if sub {
        (
            "字幕の遅延",
            100,
            Command::SubtitleDelay as fn(i32) -> Command,
        )
    } else {
        ("音声の遅延", 50, Command::AudioDelay as fn(i32) -> Command)
    };
    items.push(stepper(
        title,
        format!("{delay:+} ms"),
        adjust((delay - delta).max(-600000)),
        adjust((delay + delta).min(600000)),
        cx,
    ));
    if delay != 0 {
        items.push(note("マイナスで早く、プラスで遅くなります。"));
    }
    items.push(rule());
    if !sub {
        items.extend(output_choices(settings, cfg.audio_device.as_deref(), cx));
        items.push(output_layout(owner, cx));
    }
    let (choice, title) = if sub {
        (Choice::Subtitle, "字幕トラック")
    } else {
        (Choice::Audio, "音声トラック")
    };
    let selected_name = match mode {
        Track::Auto => labels
            .get(current.wrapping_sub(1))
            .map_or_else(|| "自動選択".to_string(), |name| format!("自動  ({name})")),
        Track::Off => "オフ".into(),
        Track::Number(n) => labels
            .get(n.saturating_sub(1))
            .cloned()
            .unwrap_or_else(|| format!("トラック {n}")),
    };
    items.push(settings.pick_list(choice, title, selected_name, cx));
    if sub {
        items.push(
            row()
                .w_full()
                .pl(px(LABEL_WIDTH))
                .mt(px(3.))
                .child(
                    push_button("add-subtitle", "字幕ファイルを追加")
                        .child("字幕ファイルを追加…")
                        .on_click(
                            cx.listener(|s, _, _, cx| pick(s.owner.clone(), Source::Subtitle, cx)),
                        ),
                )
                .into_any_element(),
        );
    }
    if settings.expanded != Some(choice) {
        return items;
    }
    let choices = [(Track::Auto, "自動選択"), (Track::Off, "オフ")]
        .into_iter()
        .chain(
            labels
                .iter()
                .enumerate()
                .map(|(i, name)| (Track::Number(i + 1), name.as_str())),
        );
    for (i, (track, label)) in choices.enumerate() {
        let selected = mode == track;
        let active = track == Track::Number(current);
        let cmd = if sub {
            Command::Subtitle(track)
        } else {
            Command::AudioTrack(track)
        };
        items.push(
            button(("track", i), "トラック選択")
                .w_full()
                .justify_start()
                .h(px(25.))
                .px(px(8.))
                .gap(px(6.))
                .mb(px(1.))
                .bg(rgb(if selected { SELECTED } else { INSET }))
                .aria_label(label.to_string())
                .child(
                    centered()
                        .size(px(14.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(if selected { ACCENT } else { MUTED }))
                        .when(selected, |s| {
                            s.child(div().size(px(6.)).rounded_full().bg(rgb(TEXT)))
                        }),
                )
                .when(i >= 2, |s| {
                    s.child(
                        number(12.)
                            .text_color(rgb(MUTED))
                            .child(format!("{:02}", i - 1)),
                    )
                })
                .child(div().flex_1().min_w_0().truncate().child(label.to_string()))
                .when(active, |s| {
                    s.child(
                        row()
                            .gap(px(5.))
                            .text_color(rgb(SIGNAL))
                            .text_size(px(13.))
                            .child(Icon::Check.draw(14., SIGNAL))
                            .child("使用中"),
                    )
                })
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.expanded = None;
                    s.command(cmd.clone(), cx);
                    cx.notify();
                }))
                .into_any_element(),
        );
    }
    items
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.owner.read(cx).page.unwrap_or(0).min(PAGES.len() - 1);
        self.sync_editor(page, window, cx);
        self.sync_plugins(page, cx);
        if page == 2
            && self.owner.read(cx).cfg().audio_device.is_some()
            && matches!(self.devices, Outputs::Unrequested)
        {
            self.refresh_outputs(cx);
        }
        let owner = self.owner.read(cx);
        let cfg = owner.cfg();
        let dirty = owner.state.dirty || self.plugins.editing();
        let editing = self.editor.editing();
        let toolbar = self.editor_toolbar(page, cx);
        let saved = owner.state.saved && !self.plugins.editing();
        let err = self
            .editor
            .error
            .clone()
            .unwrap_or_else(|| owner.state.error.clone());
        let scroll = self.scroll[page].clone();
        // Build handlers after taking a snapshot of the owner's UI settings.
        let items = match page {
            0 => playback(cfg, self.expanded == Some(Choice::Speed), cx),
            1 => video(owner, self.expanded == Some(Choice::VideoInfo), cx),
            2 | 3 => tracks(owner, page == 3, self, cx),
            KEYS => self.shortcuts(cfg, cx),
            PLUGINS => self.plugins_page(cfg, cx),
            _ => self.profiles(cfg, cx),
        };
        let conflict = self.conflict(cfg);
        let confirm = self.editor.confirm.clone();
        let modal = editing || confirm.is_some();
        let primary = match &confirm {
            Some(Command::Profile(_)) => "破棄して適用",
            Some(_) => "削除",
            None if conflict.is_some() => "置き換え",
            None if editing => "適用",
            None if saved => "保存済み",
            None => "保存",
        };
        let secondary = if modal {
            "キャンセル"
        } else {
            "閉じる"
        };
        let active_profile =
            (cfg.profile != vcat_controls::DEFAULT_PROFILE).then(|| cfg.profile.clone());
        let feedback = if confirm.is_some() {
            String::new()
        } else if !err.is_empty() {
            err.clone()
        } else if editing {
            conflict.unwrap_or_default()
        } else if dirty && !saved {
            "未保存の変更があります".into()
        } else {
            String::new()
        };
        surface()
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::capture_key))
            .on_key_down(cx.listener(Self::key))
            .child(
                row()
                    .w_full()
                    .h(px(HEADER))
                    .border_b_1()
                    .border_color(rgb(OUTLINE))
                    .child(
                        row()
                            .flex_1()
                            .h_full()
                            .pl(px(if cfg!(target_os = "macos") { 82. } else { 11. }))
                            .window_control_area(WindowControlArea::Drag)
                            .min_w_0()
                            .child("環境設定")
                            .when_some(active_profile, |s, name| {
                                s.child(
                                    div()
                                        .ml(px(12.))
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(rgb(MUTED))
                                        .child(name),
                                )
                            }),
                    )
                    .when(cfg!(windows), |row| row.child(window_buttons(window))),
            )
            .child(self.navigation(page, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .bg(rgb(PANEL))
                    .py(px(7.))
                    .children(toolbar)
                    .child(
                        div()
                            .id(("settings-body", page))
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .px(px(14.))
                            .children(items),
                    )
                    .child(scroll_indicator(scroll, 3., 3., 3.)),
            )
            .child(
                row()
                    .w_full()
                    .h(px(41.))
                    .gap(px(6.))
                    .px(px(11.))
                    .border_t_1()
                    .border_color(rgb(OUTLINE))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .max_h(px(32.))
                            .overflow_hidden()
                            .text_color(rgb(if err.is_empty() { MUTED } else { ERROR }))
                            .id("feedback")
                            .when(!feedback.is_empty(), |s| {
                                s.tooltip(tooltip(feedback.clone()))
                            })
                            .child(feedback),
                    )
                    .child(
                        push_button("save-settings", primary)
                            .w(px(if confirm.is_some() { 105. } else { 82. }))
                            .when(modal || dirty && !saved, |s| s.border_color(rgb(ACCENT)))
                            .child(primary)
                            .when(!modal, |s| {
                                let hint = if cfg!(target_os = "macos") {
                                    "設定を保存  ⌘S"
                                } else {
                                    "設定を保存  Ctrl+S"
                                };
                                s.tooltip(tooltip(hint))
                            })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                if let Some(command) = &confirm {
                                    s.command(command.clone(), cx);
                                    s.cancel_edit(cx);
                                } else if editing {
                                    s.apply_binding(false, cx);
                                } else if s.apply_plugin_edit(cx) {
                                    s.command(Command::SaveSettings, cx);
                                }
                            })),
                    )
                    .child(
                        push_button("dismiss", secondary)
                            .w(px(82.))
                            .child(secondary)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if modal {
                                    s.cancel_edit(cx);
                                } else {
                                    w.remove_window();
                                }
                            })),
                    ),
            )
    }
}
