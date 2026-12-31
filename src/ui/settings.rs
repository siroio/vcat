//! The inspector is a separate GPUI window. It issues the same player commands
//! as the transport and CLI. Opening it never resizes the video surface.
mod combo;
mod decoders;
mod inputs;
mod mixer;
mod options;
mod plugins;
mod updates;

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
const UPDATES: usize = 7;
const INTERFACE: usize = 8;
const DECODERS: usize = 9;
const MIXER: usize = 10;
const MIN_HEIGHT: f32 = 360.;
const PAGES: [&str; 11] = [
    "再生",
    "映像",
    "音声",
    "字幕",
    "キー・マウス",
    "プロファイル",
    "プラグイン",
    "アップデート",
    "画面表示",
    "デコーダー",
    "ミキサー",
];
// Retain the IPC page IDs while grouping related pages in the sidebar.
const ORDER: [usize; PAGES.len()] = [
    0, 1, 2, DECODERS, MIXER, 3, INTERFACE, KEYS, PLUGINS, PROFILES, UPDATES,
];

pub(super) struct Settings {
    owner: Entity<View>,
    focus: FocusHandle,
    scroll: [ScrollHandle; PAGES.len()],
    devices: Outputs,
    menu: Option<combo::Menu>,
    formats_selected: [Option<String>; 2],
    drag: Option<mixer::Drag>,
    video_info: bool,
    editor: Editor,
    plugins: plugins::Manager,
    updater: updates::Updater,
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
                size(px(548.), px(368.)),
                cx,
            ))),
            window_min_size: Some(size(px(512.), px(MIN_HEIGHT))),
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
                    menu: None,
                    formats_selected: Default::default(),
                    drag: None,
                    video_info: false,
                    editor: Editor::new(cx),
                    plugins: plugins::Manager::default(),
                    updater: Default::default(),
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
                s.refresh_menu(combo::OUTPUT_ID, Self::output_items, cx);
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
        self.menu = None;
        self.video_info = false;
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
        let index = ORDER.iter().position(|&id| id == page).unwrap_or_default();
        let count = ORDER.len();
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
            "esc" | "escape" if std::mem::take(&mut self.video_info) => cx.notify(),
            "esc" | "escape" => window.remove_window(),
            "tab" if event.keystroke.modifiers.shift => {
                self.select(ORDER[(index + count - 1) % count], cx)
            }
            "tab" | "down" | "right" => self.select(ORDER[(index + 1) % count], cx),
            "up" | "left" => self.select(ORDER[(index + count - 1) % count], cx),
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
        let mut nav = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(112.))
            .h_full()
            .pt(px(6.))
            .border_r_1()
            .border_color(rgb(OUTLINE))
            .bg(rgb(BG));
        for id in ORDER {
            if matches!(id, INTERFACE | PROFILES) {
                nav = nav.child(div().mx(px(10.)).my(px(3.)).h(px(1.)).bg(rgb(RULE)));
            }
            let selected = page == id;
            let title = PAGES[id];
            nav = nav.child(
                button_base(("page", id), title)
                    .role(Role::Tab)
                    .aria_selected(selected)
                    .rounded_none()
                    .w_full()
                    .h(px(24.))
                    .flex_none()
                    .justify_start()
                    .pl(px(11.))
                    .border_l_2()
                    .border_color(rgb(if selected { ACCENT } else { BG }))
                    .bg(rgb(if selected { CONTROL } else { BG }))
                    .when(!selected, |s| s.hover(|s| s.bg(rgb(PANEL))))
                    .text_color(rgb(if selected { TEXT } else { SUBTLE }))
                    .child(title)
                    .on_click(cx.listener(move |s, _, _, cx| s.select(id, cx))),
            );
        }
        nav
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

fn speed_choices(current: u16) -> Vec<(String, bool, Command)> {
    let mut presets = vec![25, 50, 75, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400];
    if let Err(index) = presets.binary_search(&current) {
        presets.insert(index, current);
    }
    presets
        .into_iter()
        .map(|rate| {
            (
                format!("{:.2}×", f64::from(rate) / 100.),
                rate == current,
                Command::Speed(rate),
            )
        })
        .collect()
}

fn playback(cfg: &Config, settings: &Settings, cx: &Context<Settings>) -> Vec<AnyElement> {
    let modes = [
        ("なし", Repeat::Off),
        ("1本", Repeat::One),
        ("リスト全体", Repeat::All),
    ];
    let mut items = vec![stepper_with_value(
        "再生速度",
        settings
            .command_button(
                "speed-choices",
                "再生速度を選択",
                format!("{:.2}×", f64::from(cfg.speed) / 100.),
                |view| speed_choices(view.cfg().speed),
                cx,
            )
            .w(px(80.))
            .h_full()
            .font_family(MONO),
        Command::SpeedDown,
        Command::SpeedUp,
        cx,
    )];
    items.extend(options::playback_steps(cfg, cx));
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
        hint("オンにすると動画のパスと再生位置を最大200件保存します。")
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

fn video(owner: &View, settings: &Settings, cx: &Context<Settings>) -> Vec<AnyElement> {
    let open = settings.video_info;
    let cfg = owner.cfg();
    let state = &owner.state;
    let limit = cfg.frame_limit_mib;
    let mut items = vec![
        checkbox(
            "既定でハードウェアデコードを優先する",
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
            "コマ送りの速さ",
            format!("{} コマ/秒", cfg.step_rate),
            Command::StepRate((cfg.step_rate - 1).max(1)),
            Command::StepRate((cfg.step_rate + 1).min(1000)),
            cx,
        ),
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
                    s.video_info = !open;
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

impl Settings {
    fn output_items(&self, cx: &gpui::App) -> Vec<combo::Row> {
        use combo::Pick;
        let selected = self.owner.read(cx).cfg().audio_device.as_deref();
        let mut rows = vec![(
            SYSTEM_OUTPUT.to_owned(),
            selected.is_none(),
            Pick::Player(Command::AudioDevice(None)),
        )];
        if let Outputs::Ready(outputs) = &self.devices {
            rows.extend(outputs.iter().map(|(id, name)| {
                (
                    name.clone(),
                    selected == Some(id.as_str()),
                    Pick::Player(Command::AudioDevice(Some(id.clone()))),
                )
            }));
        }
        let refresh = if matches!(self.devices, Outputs::Loading) {
            "取得中…"
        } else {
            "一覧を更新"
        };
        rows.push((refresh.into(), false, Pick::Refresh));
        rows
    }
}

fn output_choices(
    settings: &Settings,
    selected: Option<&str>,
    cx: &Context<Settings>,
) -> Vec<AnyElement> {
    let name = match (selected, &settings.devices) {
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
    let device = settings.combo_button(
        combo::OUTPUT_ID,
        "出力デバイス",
        name.to_owned(),
        Settings::output_items,
        cx,
    );
    let mut items = vec![setting("出力デバイス", device.flex_1())];
    if let Outputs::Failed(error) = &settings.devices {
        items.push(note(error.clone()));
    }
    items
}

fn output_layout(owner: &View, settings: &Settings, cx: &Context<Settings>) -> AnyElement {
    use AudioLayout::*;
    let name = |layout| match layout {
        Stereo => "ステレオ",
        Surround51 => "5.1",
        Surround71 => "7.1",
        Native => "出力先に合わせる",
    };
    let mut selected = name(owner.cfg().audio_layout).to_owned();
    if owner.state.audio {
        let (channels, rate) = owner.state.audio_format;
        selected.push_str(&format!("  ({channels} ch / {} kHz)", rate as f64 / 1000.));
    }
    settings.combo(
        "audio-layout",
        "出力形式",
        selected,
        move |view| {
            [Stereo, Surround51, Surround71, Native]
                .into_iter()
                .map(|layout| {
                    let rate = view.cfg().options.sample_rate;
                    let label = if layout == Native && rate == 0 {
                        "出力先に合わせる（ch 数・レート）".to_string()
                    } else {
                        let rate = if rate == 0 { 48000 } else { rate };
                        format!("{} / {} kHz", name(layout), rate as f64 / 1000.)
                    };
                    (
                        label,
                        layout == view.cfg().audio_layout,
                        Command::AudioLayout(layout),
                    )
                })
                .collect()
        },
        cx,
    )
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
    if sub {
        items.extend(settings.captions(cfg, cx));
    }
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
        items.push(output_layout(owner, settings, cx));
    }
    let (id, title) = if sub {
        ("subtitle-track", "字幕トラック")
    } else {
        ("audio-track", "音声トラック")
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
    items.push(settings.combo(
        id,
        title,
        selected_name,
        move |view| {
            let (current, mode, labels) = if sub {
                (
                    view.state.subtitle,
                    view.cfg().subtitle_track,
                    &view.state.sub_labels,
                )
            } else {
                (
                    view.state.audio_track,
                    view.cfg().audio_track,
                    &view.state.audio_labels,
                )
            };
            [
                (Track::Auto, "自動選択".to_string()),
                (Track::Off, "オフ".to_string()),
            ]
            .into_iter()
            .chain(labels.iter().enumerate().map(|(i, label)| {
                let number = i + 1;
                let active = if current == number { "使用中  " } else { "" };
                (
                    Track::Number(number),
                    format!("{number:02}  {active}{label}"),
                )
            }))
            .map(|(track, label)| {
                let command = if sub {
                    Command::Subtitle(track)
                } else {
                    Command::AudioTrack(track)
                };
                (label, mode == track, command)
            })
            .collect()
        },
        cx,
    ));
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
    } else {
        items.extend(options::mixer(cfg, cx));
    }
    items
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.owner.read(cx).page.unwrap_or(0).min(PAGES.len() - 1);
        self.sync_menu(window, cx);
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
            0 => playback(cfg, self, cx),
            1 => video(owner, self, cx),
            2 | 3 => tracks(owner, page == 3, self, cx),
            DECODERS => self.decoders(owner, cx),
            MIXER => self.mixer(owner, cx),
            KEYS => self.shortcuts(cfg, cx),
            PLUGINS => self.plugins_page(cfg, cx),
            INTERFACE => self.interface(cfg, cx),
            UPDATES => self.updates(cfg, cx),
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
            .on_mouse_move(cx.listener(Self::mixer_move))
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(Self::mixer_release))
            .on_mouse_up_out(gpui::MouseButton::Left, cx.listener(Self::mixer_release))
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
            .child(
                row()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .child(self.navigation(page, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .min_h_0()
                            .bg(rgb(PANEL))
                            .py(px(7.))
                            .children(toolbar)
                            .child(
                                div()
                                    .id(("settings-body", page))
                                    .overflow_y_scroll()
                                    .track_scroll(&scroll)
                                    .when(self.menu.is_some(), |s| {
                                        s.on_scroll(cx.listener(|s, _, _, cx| s.dismiss_menu(cx)))
                                    })
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .px(px(14.))
                                    .children(items),
                            )
                            .child(scroll_indicator(scroll, 3., 3., 3.)),
                    ),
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
            .children(self.popup(cx))
    }
}
