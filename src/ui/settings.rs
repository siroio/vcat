//! The inspector is a separate GPUI window. It issues the same player commands
//! as the transport and CLI; opening it never resizes the D3D video surface.
use super::{Source, View, icons::Icon, pick, theme::*, title_options};
use gpui::{
    AnyElement, Bounds, Context, Div, Entity, FocusHandle, FontWeight, KeyDownEvent, Role,
    ScrollHandle, Window, WindowBounds, WindowControlArea, WindowOptions, div, point, prelude::*,
    px, rgb, size,
};
use vcat_controls::{Command, Config, Repeat, Track};
use vcat_controls::{LoopAction, Review as ReviewCommand};

pub(super) const KEYS: usize = 4;
const PAGES: [(&str, Icon); 5] = [
    ("再生", Icon::Play),
    ("映像", Icon::Video),
    ("音声", Icon::Audio),
    ("字幕", Icon::Subtitle),
    ("キー操作", Icon::Keys),
];

pub(super) struct Settings {
    owner: Entity<View>,
    focus: FocusHandle,
    scroll: [ScrollHandle; PAGES.len()],
    devices: Outputs,
    expanded: Option<Choice>,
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
                size(px(766.), px(600.)),
                cx,
            ))),
            window_min_size: Some(size(px(605.), px(360.))),
            display_id: self.display,
            titlebar: title_options("設定  ·  vcat"),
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
                        eprintln!("Settings: {err}");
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
                .h(px(32.))
                .w(px(250.))
                .bg(rgb(INSET))
                .border_1()
                .border_color(rgb(if open { ACCENT } else { OUTLINE }))
                .px(px(10.))
                .gap(px(8.))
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
        match event.keystroke.key.as_str() {
            "esc" | "escape" if self.expanded.take().is_some() => cx.notify(),
            "f2" | "esc" | "escape" => window.remove_window(),
            "f1" => self.select(KEYS, cx),
            "," | "comma" if event.keystroke.modifiers.control => window.remove_window(),
            "s" if event.keystroke.modifiers.control => self.command(Command::SaveSettings, cx),
            "tab" if event.keystroke.modifiers.shift => self.select((page + count - 1) % count, cx),
            "tab" | "down" => self.select((page + 1) % count, cx),
            "up" => self.select((page + count - 1) % count, cx),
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
            "space" if self.owner.read(cx).state.size.0 > 0 => self.command(Command::Toggle, cx),
            _ => {}
        }
    }

    fn navigation(&self, page: usize, compact: bool, cx: &mut Context<Self>) -> Div {
        let mut sidebar = div()
            .h_full()
            .flex_none()
            .w(px(if compact { 136. } else { 168. }))
            .flex()
            .flex_col()
            .py(px(18.))
            .px(px(10.))
            .gap(px(4.))
            .bg(rgb(BG))
            .border_r_1()
            .border_color(rgb(OUTLINE));
        for (i, (title, icon)) in PAGES.into_iter().enumerate() {
            let on = page == i;
            if i == KEYS {
                sidebar = sidebar.child(div().mx(px(10.)).my(px(8.)).h(px(1.)).bg(rgb(RULE)));
            }
            sidebar = sidebar.child(
                button_base(("page", i), title)
                    .h(px(41.))
                    .justify_start()
                    .gap(px(12.))
                    .font_weight(FontWeight::NORMAL)
                    .text_size(px(14.))
                    .text_color(rgb(if on { ACCENT } else { SUBTLE }))
                    .when(on, |s| s.bg(rgb(SELECTED)))
                    .hover(move |s| s.bg(rgb(if on { 0x3f5a6f } else { HOVER })))
                    .child(
                        div()
                            .w(px(3.))
                            .h(px(23.))
                            .rounded(px(2.))
                            .when(on, |s| s.bg(rgb(ACCENT))),
                    )
                    .child(icon.draw(19., if on { ACCENT } else { MUTED }))
                    .child(title)
                    .on_click(cx.listener(move |s, _, _, cx| s.select(i, cx))),
            );
        }
        sidebar
    }
}

fn setting(label: &'static str, control: impl IntoElement) -> AnyElement {
    row()
        .w_full()
        .min_h(px(50.))
        .gap(px(6.))
        .justify_between()
        .child(
            div()
                .min_w_0()
                .text_size(px(14.))
                .font_weight(FontWeight::NORMAL)
                .child(label),
        )
        .child(control)
        .into_any_element()
}

fn rule() -> AnyElement {
    div()
        .w_full()
        .h(px(1.))
        .my(px(7.))
        .flex_none()
        .bg(rgb(RULE))
        .into_any_element()
}

fn note(text: impl Into<String>) -> AnyElement {
    div()
        .w_full()
        .flex_none()
        .text_size(px(13.))
        .line_height(px(20.))
        .text_color(rgb(MUTED))
        .child(text.into())
        .into_any_element()
}

fn switch(title: &'static str, on: bool, command: Command, cx: &Context<Settings>) -> AnyElement {
    setting(
        title,
        button_base(title, title)
            .role(Role::Switch)
            .w(px(44.))
            .h(px(24.))
            .p(px(3.))
            .rounded(px(12.))
            .bg(rgb(if on { ACCENT } else { 0x52565e }))
            .when(on, |s| s.justify_end())
            .when(!on, |s| s.justify_start())
            .hover(move |s| s.bg(rgb(if on { 0xacdaff } else { 0x666b75 })))
            .child(
                div()
                    .size(px(18.))
                    .rounded_full()
                    .bg(rgb(if on { 0x1b3444 } else { 0xe8ebef })),
            )
            .on_click(cx.listener(move |s, _, _, cx| s.command(command.clone(), cx))),
    )
}

fn stepper(
    title: &'static str,
    value: String,
    down: Command,
    up: Command,
    cx: &Context<Settings>,
) -> AnyElement {
    let font = if value.len() > 12 { 11. } else { 14. };
    stepper_with_value(
        title,
        number(font)
            .min_w(px(105.))
            .px(px(5.))
            .text_color(rgb(TEXT))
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
        button_base((title, id), if id == 0 { "減らす" } else { "増やす" })
            .size(px(32.))
            .rounded(px(3.))
            .bg(tint(0x48515b, 0x404750))
            .hover(|s| s.bg(rgb(0x51555d)))
            .child(icon.draw(17., TEXT))
            .on_click(cx.listener(move |s, _, _, cx| s.command(command.clone(), cx)))
    };
    setting(
        title,
        row()
            .bg(rgb(INSET))
            .border_1()
            .border_color(rgb(OUTLINE))
            .rounded(px(4.))
            .p(px(1.))
            .child(key(0, Icon::Minus, down))
            .child(value)
            .child(key(1, Icon::Plus, up)),
    )
}

fn segment(
    id: &'static str,
    values: impl IntoIterator<Item = (&'static str, bool, Command)>,
    cx: &Context<Settings>,
) -> Div {
    let mut segment = row()
        .p(px(2.))
        .gap(px(2.))
        .rounded(px(5.))
        .bg(rgb(INSET))
        .border_1()
        .border_color(rgb(OUTLINE));
    for (i, (label, on, cmd)) in values.into_iter().enumerate() {
        segment = segment.child(
            button_base((id, i), label)
                .flex_1()
                .min_w_0()
                .h(px(30.))
                .rounded(px(3.))
                .font_weight(FontWeight::NORMAL)
                .bg(rgb(if on { SELECTED } else { 0x292c32 }))
                .text_color(rgb(if on { ACCENT } else { SUBTLE }))
                .hover(move |s| s.bg(rgb(if on { 0x3f5a6f } else { HOVER })))
                .child(label)
                .on_click(cx.listener(move |s, _, _, cx| {
                    if matches!(cmd, Command::Speed(_)) {
                        s.expanded = None;
                        cx.notify();
                    }
                    s.command(cmd.clone(), cx)
                })),
        );
    }
    segment
}

fn playback(cfg: &Config, open: bool, cx: &Context<Settings>) -> Vec<AnyElement> {
    let speeds = [
        ("0.5×", 50),
        ("0.75×", 75),
        ("1.0×", 100),
        ("1.25×", 125),
        ("1.5×", 150),
        ("2.0×", 200),
    ];
    let modes = [
        ("オフ", Repeat::Off),
        ("1 本", Repeat::One),
        ("リスト", Repeat::All),
    ];
    let mut items = vec![stepper_with_value(
        "再生速度",
        button("speed-choices", "再生速度を選択")
            .w(px(105.))
            .h(px(32.))
            .gap(px(6.))
            .child(number(14.).child(format!("{:.2}×", f64::from(cfg.speed) / 100.)))
            .child(if open { Icon::Up } else { Icon::Down }.draw(14., MUTED))
            .on_click(cx.listener(move |s, _, _, cx| {
                s.expanded = (!open).then_some(Choice::Speed);
                cx.notify();
            })),
        Command::SpeedDown,
        Command::SpeedUp,
        cx,
    )];
    if open {
        items.push(
            segment(
                "preset",
                speeds.map(|(name, n)| (name, cfg.speed == n, Command::Speed(n))),
                cx,
            )
            .w_full()
            .mt(px(6.))
            .mb(px(10.))
            .font_family(MONO)
            .into_any_element(),
        );
    }
    items.extend([
        rule(),
        switch(
            "開いたら再生する",
            cfg.autoplay,
            Command::Autoplay(!cfg.autoplay),
            cx,
        ),
        switch(
            "次の動画を自動で再生",
            cfg.auto_next,
            Command::AutoNext(!cfg.auto_next),
            cx,
        ),
        setting(
            "リピート",
            segment(
                "loop-mode",
                modes.map(|(name, m)| (name, cfg.repeat == m, Command::Repeat(m))),
                cx,
            )
            .w(px(220.)),
        ),
        rule(),
        switch(
            "前回の位置から再開",
            cfg.resume,
            Command::Resume(!cfg.resume),
            cx,
        ),
        note("オンにすると、動画のパスと再生位置を最大200件までこの PC に記録します。"),
    ]);
    items
}

fn info(name: &'static str, value: impl Into<String>) -> Div {
    row()
        .w_full()
        .justify_between()
        .h(px(26.))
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
        switch(
            "ハードウェアデコード",
            cfg.hwdec,
            Command::Hwdec(!cfg.hwdec),
            cx,
        ),
        note("次に動画を開いたときから反映されます。"),
        setting(
            "HDR → SDR 変換",
            segment(
                "tone-map",
                [
                    ("自動", cfg.tone_mapping, Command::ToneMapping(true)),
                    ("オフ", !cfg.tone_mapping, Command::ToneMapping(false)),
                ],
                cx,
            )
            .w(px(175.)),
        ),
        switch(
            "対応画面で HDR10 出力",
            cfg.native_hdr,
            Command::NativeHdr(!cfg.native_hdr),
            cx,
        ),
        rule(),
        stepper(
            "コマ履歴の上限",
            format!("{limit} MiB"),
            Command::CacheLimit(limit.saturating_sub(32)),
            Command::CacheLimit(limit.saturating_add(32).min(usize::MAX / 1048576)),
            cx,
        ),
        note("0 MiB ではコマを戻すたびに再デコードします。"),
    ];
    if state.size.0 > 0 {
        items.push(rule());
        items.push(
            button("video-details", "映像と GPU の情報")
                .w_full()
                .h(px(36.))
                .gap(px(7.))
                .justify_start()
                .child(if open { Icon::Down } else { Icon::Right }.draw(15., MUTED))
                .child("映像情報")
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
        let decoder = if state.hardware { "D3D11VA" } else { "CPU" };
        let out = if state.native_hdr_active {
            "HDR10"
        } else {
            "SDR"
        };
        items.push(
            div()
                .mt(px(2.))
                .w_full()
                .px(px(14.))
                .py(px(9.))
                .rounded(px(5.))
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
        (None, _) => "Windows の既定のデバイス",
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
                .h(px(36.))
                .justify_start()
                .px(px(12.))
                .mb(px(2.))
                .gap(px(9.))
                .bg(rgb(if on { SELECTED } else { BG }))
                .child(Icon::Audio.draw(16., if on { ACCENT } else { MUTED }))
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
    add(0usize, None, "Windows の既定のデバイス".into());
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
            "文字サイズ",
            format!("{} px", cfg.subtitle_size),
            Command::SubtitleSize((cfg.subtitle_size - 2).max(12)),
            Command::SubtitleSize((cfg.subtitle_size + 2).min(64)),
            cx,
        )]
    } else {
        vec![
            stepper(
                "音量",
                format!("{} %", cfg.volume),
                Command::VolumeDown,
                Command::VolumeUp,
                cx,
            ),
            switch("ミュート", cfg.muted, Command::Mute, cx),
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
    }
    let (choice, title) = if sub {
        (Choice::Subtitle, "字幕トラック")
    } else {
        (Choice::Audio, "音声トラック")
    };
    let selected_name = match mode {
        Track::Auto => labels
            .get(current.wrapping_sub(1))
            .map_or_else(|| "自動選択".to_string(), |name| format!("自動  ·  {name}")),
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
                .justify_end()
                .child(
                    button("add-subtitle", "字幕ファイルを追加")
                        .h(px(32.))
                        .px(px(10.))
                        .gap(px(6.))
                        .bg(rgb(CONTROL))
                        .child(Icon::Plus.draw(15., TEXT))
                        .child("字幕ファイルを追加")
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
                .h(px(39.))
                .px(px(12.))
                .gap(px(10.))
                .mb(px(2.))
                .bg(rgb(if selected { SELECTED } else { BG }))
                .aria_label(label.to_string())
                .child(
                    centered()
                        .size(px(14.))
                        .rounded_full()
                        .border_1()
                        .border_color(rgb(if selected { ACCENT } else { MUTED }))
                        .when(selected, |s| {
                            s.child(div().size(px(8.)).rounded_full().bg(rgb(ACCENT)))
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

fn key_name(key: &str) -> String {
    match key {
        "space" => "Space".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "down" => "↓".into(),
        "up" => "↑".into(),
        "esc" => "Esc".into(),
        _ if key.len() == 1
            || key
                .strip_prefix('f')
                .is_some_and(|n| n.parse::<u8>().is_ok()) =>
        {
            key.to_uppercase()
        }
        _ => key.to_owned(),
    }
}

fn key_row(label: String, keys: Vec<String>) -> AnyElement {
    row()
        .w_full()
        .h(px(39.))
        .border_b_1()
        .border_color(rgb(RULE))
        .gap(px(6.))
        .child(div().flex_1().min_w_0().truncate().child(label))
        .children(keys.into_iter().map(|key| {
            centered()
                .min_w(px(30.))
                .px(px(8.))
                .h(px(25.))
                .rounded(px(4.))
                .border_1()
                .border_color(rgb(EDGE))
                .bg(rgb(CONTROL))
                .font_family(LATIN)
                .font_weight(FontWeight::NORMAL)
                .text_size(px(13.))
                .child(key)
        }))
        .into_any_element()
}

fn shortcuts(cfg: &Config) -> Vec<AnyElement> {
    use Command::*;
    let mut items = vec![
        note("キー割り当ては config.toml の [keybinds] で変更できます。"),
        key_row("ファイルを開く".into(), vec!["Ctrl + O".into()]),
        key_row("フォルダを開く".into(), vec!["Ctrl + Shift + O".into()]),
        key_row("全画面切替".into(), vec!["F".into()]),
        key_row("設定".into(), vec!["F2".into(), "Ctrl + ,".into()]),
        key_row("キー操作".into(), vec!["F1".into()]),
        key_row("再生リスト".into(), vec!["F3".into()]),
        key_row("リスト内を検索".into(), vec!["Ctrl + F".into()]),
        key_row("レビュー".into(), vec!["F4".into()]),
        key_row("コマ番号へ移動".into(), vec!["Ctrl + G".into()]),
        key_row("フレームをコピー".into(), vec!["Ctrl + C".into()]),
        key_row("比較線を移動".into(), vec!["Shift + ドラッグ".into()]),
        key_row(
            "拡大・縮小・全体表示".into(),
            vec!["Ctrl + ＋".into(), "Ctrl + －".into(), "Ctrl + 0".into()],
        ),
        key_row(
            "拡大中の表示位置を移動".into(),
            vec!["Ctrl + ドラッグ".into()],
        ),
    ];
    let mut groups: Vec<(&Command, Vec<String>)> = Vec::new();
    for (key, cmd) in cfg
        .bindings()
        .filter(|(key, _)| !matches!(*key, "f1" | "f2" | "f3" | "f4" | "f"))
    {
        if let Some((_, keys)) = groups.iter_mut().find(|(other, _)| *other == cmd) {
            keys.push(key_name(key));
        } else {
            groups.push((cmd, vec![key_name(key)]));
        }
    }
    for (cmd, keys) in groups {
        let label = match cmd {
            Toggle => "再生・一時停止",
            Step(-1) => "1コマ戻す",
            Step(1) => "1コマ進める",
            Prev => "前の動画",
            Next => "次の動画",
            VolumeUp => "音量を上げる",
            VolumeDown => "音量を下げる",
            Mute => "ミュート",
            NextAudio => "音声切替",
            NextSubtitle => "字幕切替",
            Speed(100) => "等速に戻す",
            SpeedDown => "減速",
            SpeedUp => "加速",
            Review(ReviewCommand::Loop(LoopAction::A)) => "区間の開始点 A",
            Review(ReviewCommand::Loop(LoopAction::B)) => "終了点 B を設定してリピート",
            Review(ReviewCommand::Loop(LoopAction::Toggle)) => "A–B リピート切替",
            Review(ReviewCommand::Loop(LoopAction::Clear)) => "区間を解除",
            Review(ReviewCommand::Mark(_)) => "マーカーを追加",
            Review(ReviewCommand::Pin) => "現在のコマを比較用に固定",
            Review(ReviewCommand::ToggleComparison) => "比較表示を切り替え",
            Review(ReviewCommand::SaveFrame(None)) => "フレームを PNG 保存",
            Play => "再生",
            Pause => "一時停止",
            Quit => "終了",
            _ => &cmd.request().unwrap_or_default(),
        };
        items.push(key_row(label.to_string(), keys));
    }
    items
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.owner.read(cx).page.unwrap_or(0).min(PAGES.len() - 1);
        if page == 2
            && self.owner.read(cx).cfg().audio_device.is_some()
            && matches!(self.devices, Outputs::Unrequested)
        {
            self.refresh_outputs(cx);
        }
        let owner = self.owner.read(cx);
        let cfg = owner.cfg();
        let dirty = cfg != &owner.config;
        let saved = owner.state.saved;
        let err = owner.state.error.clone();
        let (title, _) = PAGES[page];
        let width = f32::from(window.viewport_size().width);
        let compact = width < 690.;
        let scroll = self.scroll[page].clone();
        // Build handlers after taking a snapshot of the owner's UI settings.
        let items = match page {
            0 => playback(cfg, self.expanded == Some(Choice::Speed), cx),
            1 => video(owner, self.expanded == Some(Choice::VideoInfo), cx),
            2 | 3 => tracks(owner, page == 3, self, cx),
            _ => shortcuts(cfg),
        };
        let feedback = if !err.is_empty() {
            err.clone()
        } else if dirty && !saved {
            "次回も使うには保存してください。".into()
        } else {
            String::new()
        };
        surface()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .child(
                row()
                    .w_full()
                    .h(px(HEADER))
                    .bg(rgb(BG))
                    .border_b_1()
                    .border_color(rgb(OUTLINE))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .items_center()
                            .h_full()
                            .px(px(16.))
                            .gap(px(10.))
                            .window_control_area(WindowControlArea::Drag)
                            .child(Icon::Mark.draw(16., ACCENT))
                            .child(
                                div()
                                    .text_color(rgb(SUBTLE))
                                    .font_weight(FontWeight::NORMAL)
                                    .child("設定"),
                            ),
                    )
                    .child(window_buttons(window)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.navigation(page, compact, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .px(px(if compact { 18. } else { 26. }))
                            .bg(rgb(PANEL))
                            .child(
                                row()
                                    .w_full()
                                    .h(px(57.))
                                    .border_b_1()
                                    .border_color(rgb(RULE))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_size(px(17.))
                                            .line_height(px(30.))
                                            .child(title),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("settings-body", page))
                                    .overflow_y_scroll()
                                    .track_scroll(&scroll)
                                    .flex_1()
                                    .min_h_0()
                                    .py(px(10.))
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .children(items),
                            )
                            .child(scroll_indicator(scroll, 64., 7., 7.)),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .h(px(64.))
                    .gap(px(10.))
                    .px(px(18.))
                    .border_t_1()
                    .border_color(rgb(OUTLINE))
                    .bg(rgb(BG))
                    .when(dirty && err.is_empty(), |s| {
                        s.child(div().size(px(6.)).rounded_full().bg(rgb(ACCENT)))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .max_h(px(42.))
                            .overflow_hidden()
                            .text_color(rgb(if !err.is_empty() {
                                ERROR
                            } else if saved {
                                SIGNAL
                            } else {
                                SUBTLE
                            }))
                            .child(feedback),
                    )
                    .child(
                        button("dismiss", "閉じる")
                            .h(px(36.))
                            .w(px(86.))
                            .bg(rgb(CONTROL))
                            .border_1()
                            .border_color(rgb(EDGE))
                            .child("閉じる")
                            .on_click(|_, w, _| w.remove_window()),
                    )
                    .child(
                        button_base("save-settings", "設定を保存")
                            .w(px(134.))
                            .h(px(36.))
                            .gap(px(8.))
                            .bg(primary())
                            .text_color(rgb(0x172d3b))
                            .font_weight(FontWeight::SEMIBOLD)
                            .hover(|s| s.bg(rgb(0xacdaff)))
                            .active(|s| s.bg(rgb(0x82b4d8)))
                            .child(if saved { Icon::Check } else { Icon::Save }.draw(17., 0x172d3b))
                            .child(if saved {
                                "保存済み"
                            } else {
                                "設定を保存"
                            })
                            .tooltip(tooltip("設定を保存  Ctrl+S"))
                            .on_click(
                                cx.listener(|s, _, _, cx| s.command(Command::SaveSettings, cx)),
                            ),
                    ),
            )
    }
}
