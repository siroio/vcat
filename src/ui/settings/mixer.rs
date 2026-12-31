//! Bipolar controls for the active PCM path. Each drag emits at most one
//! command per distinct step, without reopening the device or saving to disk.
use super::*;
use gpui::{MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, bounds, canvas, fill};
use std::{cell::Cell, rc::Rc};
use vcat_controls::{
    Preference::{self, *},
    StereoMode,
};

const MODES: [(StereoMode, &str); 5] = [
    (StereoMode::Normal, "標準"),
    (StereoMode::Swap, "左右を入れ替え"),
    (StereoMode::Mono, "モノラル（左右を合成）"),
    (StereoMode::Left, "左の音を両方に出力"),
    (StereoMode::Right, "右の音を両方に出力"),
];

pub(super) fn rate_name(rate: u32) -> String {
    if rate == 0 {
        "自動（出力形式に従う）".into()
    } else {
        format!("{} kHz", rate as f64 / 1000.)
    }
}

fn buffer_choices(value: u16) -> Vec<u16> {
    let mut sizes = vec![20, 40, 60, 80, 100, 120, 160, 200, 250];
    if let Err(i) = sizes.binary_search(&value) {
        sizes.insert(i, value);
    }
    sizes
}

fn value_at(x: f32, left: f32, width: f32, range: i16) -> i16 {
    let p = (x - left) / width.max(1.);
    ((p * 2. - 1.).clamp(-1., 1.) * f32::from(range)).round() as i16
}

pub(super) struct Drag {
    title: &'static str,
    left: f32,
    width: f32,
    value: i16,
    range: i16,
    command: fn(i16) -> Preference,
}

impl Settings {
    fn drag_to(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some(d) = self.drag.as_mut() else { return };
        let value = value_at(x, d.left, d.width, d.range);
        if value != d.value {
            d.value = value;
            let cmd = (d.command)(value);
            self.command(Command::Set(cmd), cx);
            cx.notify();
        }
    }

    pub(super) fn mixer_move(
        &mut self,
        ev: &MouseMoveEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.is_some() {
            if ev.pressed_button == Some(MouseButton::Left) {
                self.drag_to(ev.position.x.into(), cx);
            } else {
                self.drag = None;
                cx.notify();
            }
        }
    }

    pub(super) fn mixer_release(
        &mut self,
        ev: &MouseUpEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag.is_some() {
            self.drag_to(ev.position.x.into(), cx);
            self.drag = None;
            cx.notify();
        }
    }

    fn slider(
        &self,
        title: &'static str,
        current: i16,
        range: i16,
        command: fn(i16) -> Preference,
        cx: &Context<Self>,
    ) -> AnyElement {
        let position = Rc::new(Cell::new((0., 1.)));
        let anchor = position.clone();
        let drag = self.drag.as_ref().filter(|d| d.title == title);
        let value = drag.map_or(current, |d| d.value);
        let shown = match (range, value) {
            (100, 0) => "中央".to_owned(),
            (100, _) => format!("{} {}", if value < 0 { "L" } else { "R" }, value.abs()),
            (_, 0) => "0 dB".to_owned(),
            _ => format!("{value:+} dB"),
        };
        let active = drag.is_some();
        let field = div()
            .id(title)
            .role(Role::Slider)
            .aria_label(title)
            .aria_numeric_value(value as f64)
            .aria_value(shown.clone())
            .cursor_pointer()
            .tab_stop(true)
            .focusable()
            .h(px(24.))
            .flex_1()
            .min_w_0()
            .border_1()
            .border_color(rgb(PANEL))
            .focus_visible(|s| s.border_color(rgb(ACCENT)))
            .child(
                canvas(
                    move |area, _, _| {
                        anchor.set((
                            f32::from(area.left()) + 7.,
                            (f32::from(area.size.width) - 14.).max(1.),
                        ));
                    },
                    move |area, _, window, _| {
                        let span = (f32::from(area.size.width) - 14.).max(1.);
                        let center = (span / 2.).round();
                        let x = (span * (1. + f32::from(value) / f32::from(range)) / 2.).round();
                        let origin = area.origin + point(px(7.), px(10.));
                        let mut paint = |left, top, w, h, color| {
                            window.paint_quad(fill(
                                bounds(origin + point(px(left), px(top)), size(px(w), px(h))),
                                rgb(color),
                            ));
                        };
                        for tick in 0..=8 {
                            let pos = (span * tick as f32 / 8.).round();
                            let len = if tick == 4 {
                                14.
                            } else if tick % 2 == 0 {
                                10.
                            } else {
                                6.
                            };
                            paint(
                                pos,
                                1. - len / 2.,
                                1.,
                                len,
                                if tick == 4 { MUTED } else { RULE },
                            );
                        }
                        paint(0., -1., span, 4., OUTLINE);
                        if x != center {
                            paint(center.min(x), 0., (center - x).abs(), 2., ACCENT);
                        }
                        paint(x - 6., -7., 12., 16., OUTLINE);
                        paint(x - 5., -6., 10., 14., if active { ACCENT } else { SUBTLE });
                        paint(x - 1., -6., 2., 14., BG);
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |s, ev: &MouseDownEvent, _, cx| {
                    if ev.click_count >= 2 {
                        s.drag = None;
                        s.command(Command::Set(command(0)), cx);
                        cx.notify();
                        return;
                    }
                    let (left, width) = position.get();
                    s.drag = Some(Drag {
                        title,
                        left,
                        width,
                        value,
                        range,
                        command,
                    });
                    s.drag_to(ev.position.x.into(), cx);
                    cx.notify();
                }),
            )
            .on_key_down(cx.listener(move |s, ev: &KeyDownEvent, w, cx| {
                let amount = if ev.keystroke.modifiers.shift { 5 } else { 1 };
                let next = match ev.keystroke.key.as_str() {
                    "left" | "down" => value - amount,
                    "right" | "up" => value + amount,
                    "home" => -range,
                    "end" => range,
                    "0" | "enter" => 0,
                    _ => return,
                };
                cx.stop_propagation();
                w.prevent_default();
                s.command(Command::Set(command(next.clamp(-range, range))), cx);
            }));
        setting(
            title,
            row().flex_1().min_w_0().gap(px(8.)).child(field).child(
                button((title, 0usize), "初期値に戻す")
                    .w(px(60.))
                    .h(px(22.))
                    .bg(rgb(INSET))
                    .tooltip(tooltip("クリックで初期値に戻す"))
                    .child(number(12.).child(shown))
                    .on_click(
                        cx.listener(move |s, _, _, cx| s.command(Command::Set(command(0)), cx)),
                    ),
            ),
        )
    }

    pub(super) fn mixer(&self, view: &View, cx: &Context<Self>) -> Vec<AnyElement> {
        let o = view.cfg().options;
        let mode = MODES.iter().find(|x| x.0 == o.stereo).unwrap().1;
        let mut items = vec![
            self.combo(
                "sample-rate",
                "出力レート",
                rate_name(o.sample_rate),
                |v| {
                    [0, 44100, 48000, 88200, 96000, 176400, 192000]
                        .into_iter()
                        .map(|n| {
                            (
                                rate_name(n),
                                n == v.cfg().options.sample_rate,
                                Command::Set(SampleRate(n)),
                            )
                        })
                        .collect()
                },
                cx,
            ),
            self.combo(
                "buffer-ms",
                "バッファ",
                format!("{} ms", o.buffer_ms),
                |v| {
                    let buffer = v.cfg().options.buffer_ms;
                    buffer_choices(buffer)
                        .into_iter()
                        .map(|n| (format!("{n} ms"), n == buffer, Command::Set(BufferMs(n))))
                        .collect()
                },
                cx,
            ),
            self.combo(
                "audio-routing",
                "左右チャンネル",
                mode.into(),
                |v| {
                    MODES
                        .into_iter()
                        .map(|(m, title)| {
                            (
                                title.into(),
                                m == v.cfg().options.stereo,
                                Command::Set(Stereo(m)),
                            )
                        })
                        .collect()
                },
                cx,
            ),
            self.slider("バランス", o.balance, 100, Balance, cx),
            rule(),
            row()
                .h(px(28.))
                .w_full()
                .justify_between()
                .child("イコライザー")
                .child(
                    push_button("flat", "イコライザーをリセット")
                        .px(px(8.))
                        .child("フラットに戻す")
                        .on_click(cx.listener(|s, _, _, cx| {
                            for change in [Preamp(0), Bass(0), Mid(0), Treble(0)] {
                                s.command(Command::Set(change), cx);
                            }
                        })),
                )
                .into_any_element(),
            self.slider("プリアンプ", o.preamp_db, 12, Preamp, cx),
            self.slider("低域　200 Hz", o.bass_db, 12, Bass, cx),
            self.slider("中域　1 kHz", o.mid_db, 12, Mid, cx),
            self.slider("高域　4 kHz", o.treble_db, 12, Treble, cx),
        ];
        if view.state.audio {
            let (channels, rate) = view.state.audio_format;
            items.push(note(format!(
                "{}   /   {channels} ch   /   {}",
                crate::decoders::AUDIO_BACKEND,
                rate_name(rate)
            )));
        }
        items
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bipolar_controls_have_exact_endpoints_and_center() {
        for range in [12, 100] {
            for n in -range..=range {
                let x = 20. + f32::from(n + range);
                assert_eq!(value_at(x, 20., 2. * f32::from(range), range), n);
            }
            assert_eq!(value_at(-10., 0., 100., range), -range);
            assert_eq!(value_at(140., 0., 100., range), range);
        }
    }
    #[test]
    fn cli_buffer_sizes_are_retained_without_duplicates() {
        for n in 20..=250 {
            let list = buffer_choices(n);
            assert_eq!(list.iter().filter(|&&v| v == n).count(), 1);
            assert!(list.is_sorted());
        }
    }
}
