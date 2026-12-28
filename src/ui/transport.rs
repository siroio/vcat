use super::{
    Source, TRANSPORT, View,
    icons::Icon,
    pick,
    ruler::{clock, milliseconds},
    theme::*,
};
use gpui::{
    Context, Div, FontWeight, MouseButton, MouseDownEvent, Role, ScrollEvent, Stateful, bounds,
    canvas, div, fill, point, prelude::*, px, rgb, size,
};
use vcat_controls::{Command, Repeat};

pub(super) fn height(width: f32) -> f32 {
    if width >= 780. { TRANSPORT } else { 64. }
}

struct Layout {
    padding: f32,
    display: f32,
    key: f32,
    volume: f32,
    loop_key: bool,
    speed: bool,
    cc: bool,
}

impl Layout {
    fn new(w: f32) -> Self {
        Self {
            padding: if w >= 880. { 16. } else { 10. },
            display: if w >= 1000. {
                282.
            } else if w >= 780. {
                227.
            } else {
                161.
            },
            key: if w >= 1000. {
                44.
            } else if w >= 880. {
                39.
            } else if w >= 680. {
                35.
            } else {
                31.
            },
            volume: if w >= 1000. {
                110.
            } else if w >= 880. {
                84.
            } else if w >= 780. {
                68.
            } else {
                0.
            },
            loop_key: w >= 640.,
            speed: w >= 712.,
            cc: w >= 950.,
        }
    }
}

fn frame_text(frame: Option<u64>) -> String {
    frame.map_or_else(|| "—".into(), |n| format!("{n:06}"))
}

impl View {
    fn display(&self, width: f32) -> Div {
        let state = &self.state;
        let us = self.scrub.unwrap_or(state.position);
        let active = state.size.0 != 0;
        let color = if active { TEXT } else { MUTED };
        let time_color = if active || self.scrub.is_some() {
            ACCENT
        } else {
            SUBTLE
        };
        let frame = if self.scrub.is_some() {
            None
        } else {
            state.frame
        };
        let value = frame_text(frame);
        let duration = clock(state.duration, true);
        let hours = us >= 3_600_000_000;
        let large = width >= 280.;
        let compact = width < 210.;
        let value_size = if large {
            23.
        } else if compact {
            18.
        } else {
            19.
        };
        let mut well = row()
            .w(px(width))
            .h(px(if compact { 48. } else { 56. }))
            .rounded(px(5.))
            .bg(tint(0x101214, 0x17191d))
            .border_1()
            .border_color(rgb(OUTLINE))
            .px(px(if large { 12. } else { 9. }))
            .justify_between()
            .overflow_hidden();
        let tc = row()
            .child(
                number(value_size)
                    .text_color(rgb(color))
                    .child(clock(us, large || compact || hours)),
            )
            .child(
                number(value_size - 2.)
                    .text_color(rgb(time_color))
                    .child(milliseconds(us)),
            );
        let cap = |label: &'static str| {
            div()
                .font_family(LATIN)
                .font_weight(FontWeight::BOLD)
                .text_size(px(10.))
                .line_height(px(14.))
                .text_color(rgb(MUTED))
                .child(label)
        };
        if compact {
            return well
                .flex_col()
                .justify_center()
                .gap(px(1.))
                .child(tc)
                .child(
                    row()
                        .w_full()
                        .justify_between()
                        .child(number(11.).text_color(rgb(MUTED)).child(duration))
                        .child(number(11.).text_color(rgb(SUBTLE)).child(format!(
                            "#{}",
                            frame.map_or_else(|| "—".into(), |n| n.to_string())
                        ))),
                );
        }
        well = well
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .w(px(if large { 162. } else { 132. }))
                    .child(
                        row()
                            .w_full()
                            .justify_between()
                            .child(cap(if self.scrub.is_some() { "SEEK" } else { "TIME" }))
                            .child(number(11.).text_color(rgb(MUTED)).child(duration)),
                    )
                    .child(tc),
            )
            .child(divider(34.));
        let frame_size = if value.len() > 7 {
            14.
        } else if large {
            20.
        } else {
            16.
        };
        well.child(
            div()
                .flex()
                .flex_col()
                .items_end()
                .justify_center()
                .w(px(if large { 78. } else { 61. }))
                .gap(px(1.))
                .child(cap("FRAME"))
                .child(
                    number(frame_size)
                        .line_height(px(value_size + 4.))
                        .text_color(rgb(color))
                        .child(value),
                ),
        )
    }

    fn transport_keys(&self, layout: &Layout, cx: &mut Context<Self>) -> Div {
        let state = &self.state;
        let active = state.size.0 != 0;
        let key = layout.key;
        let tall = key >= 39.;
        let h = if tall { 42. } else { 36. };
        let mut bank = row().gap(px(2.)).bg(rgb(OUTLINE)).rounded(px(6.)).p(px(2.));
        let play = if state.playing {
            Icon::Pause
        } else {
            Icon::Play
        };
        let play_hint = if !active {
            "ファイルを開く"
        } else if state.playing {
            "一時停止  Space"
        } else {
            "再生  Space"
        };
        for (id, hint, icon, cmd, enabled) in [
            (
                "prev",
                "前の動画  P",
                Icon::Previous,
                Command::Prev,
                state.index > 1,
            ),
            (
                "back",
                "1コマ戻す  ←",
                Icon::StepBack,
                Command::Step(-1),
                active,
            ),
            ("toggle", play_hint, play, Command::Toggle, true),
            (
                "forward",
                "1コマ進める  →",
                Icon::StepForward,
                Command::Step(1),
                active,
            ),
            (
                "next",
                "次の動画  N",
                Icon::Next,
                Command::Next,
                state.index < state.count,
            ),
        ] {
            let primary_key = id == "toggle";
            let ink = if primary_key {
                0x261b12
            } else if enabled {
                TEXT
            } else {
                DISABLED
            };
            let size = if primary_key {
                25.
            } else if tall {
                20.
            } else {
                18.
            };
            let control = button_base(id, hint)
                .w(px(if primary_key { key + 16. } else { key }))
                .h(px(h))
                .rounded(px(if primary_key || id == "prev" || id == "next" {
                    4.
                } else {
                    2.
                }))
                .bg(if primary_key {
                    primary()
                } else {
                    tint(0x3a3e44, 0x2c2f35)
                })
                .border_t_1()
                .border_color(rgb(if primary_key { 0xffd4a7 } else { 0x4c5057 }))
                .when(!primary_key && enabled, |s| s.hover(|s| s.bg(rgb(HOVER))))
                .when(primary_key, |s| {
                    s.hover(|s| s.bg(rgb(0xffc684)))
                        .active(|s| s.bg(rgb(0xe98e3c)))
                })
                .when(!enabled, |s| {
                    s.cursor_default().hover(|s| s.bg(rgb(0x303238)))
                })
                .tooltip(tooltip(hint))
                .child(icon.draw(size, ink))
                .when(enabled, |s| {
                    s.on_click(cx.listener(move |v, _, _, cx| {
                        if primary_key && v.state.size.0 == 0 {
                            pick(cx.entity(), Source::File, cx);
                        } else {
                            v.player.command(cmd.clone());
                        }
                    }))
                });
            bank = bank.child(control);
        }
        let gap = if tall { 12. } else { 6. };
        row()
            .gap(px(gap))
            .when(layout.loop_key, |s| {
                let (icon, label, cmd) = match state.repeat {
                    Repeat::Off => (Icon::Loop, "リピートなし", Repeat::One),
                    Repeat::One => (Icon::LoopOne, "この動画をリピート", Repeat::All),
                    Repeat::All => (Icon::Loop, "リストをリピート", Repeat::Off),
                };
                s.child(
                    tool("repeat", label, icon, state.repeat != Repeat::Off).on_click(
                        cx.listener(move |v, _, _, _| v.player.command(Command::Repeat(cmd))),
                    ),
                )
            })
            .child(bank)
            .when(layout.speed, |s| {
                let speed = self.cfg().speed;
                s.child(
                    button("speed", "再生速度")
                        .w(px(60.))
                        .h(px(32.))
                        .border_1()
                        .border_color(rgb(0x454950))
                        .bg(rgb(0x2b2e33))
                        .tooltip(tooltip("再生速度  [  ]    ホイールで調整"))
                        .child(
                            number(14.)
                                .text_color(rgb(if speed == 100 { TEXT } else { ACCENT }))
                                .child(format!("{:.2}×", f64::from(speed) / 100.)),
                        )
                        .on_scroll(cx.listener(|v, event: &ScrollEvent, _, cx| {
                            cx.stop_propagation();
                            let dy = event.delta.pixel_delta(px(1.)).y;
                            if dy != px(0.) {
                                v.player.command(if dy > px(0.) {
                                    Command::SpeedUp
                                } else {
                                    Command::SpeedDown
                                });
                            }
                        }))
                        .on_click(cx.listener(|v, _, _, cx| v.show_settings(Some(0), cx))),
                )
            })
    }

    pub(super) fn drag_volume(&mut self, x: f32) {
        let (origin, span) = self.fader.get();
        let target = volume_at(x, origin, span);
        if self.volume_drag != Some(target) {
            self.player.command(Command::Volume(target));
            self.volume_drag = Some(target);
        }
    }

    fn fader(&self, width: f32, value: u8, muted: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let levels = self.state.peaks.map(meter_fraction);
        let range = self.fader.clone();
        let dragging = self.volume_drag.is_some();
        div()
            .id("gain")
            .role(Role::Slider)
            .aria_label("音量")
            .w(px(width))
            .h(px(44.))
            .flex_none()
            .cursor_pointer()
            .child(
                canvas(
                    move |area, _, _| {
                        // Derive the drag range from the actual flex layout, including DPI rounding.
                        range.set((
                            f32::from(area.origin.x) + 5.,
                            f32::from(area.size.width) - 10.,
                        ));
                    },
                    move |area, _, window, _| {
                        let mut rect = |x: f32, y: f32, w: f32, h: f32, c: u32| {
                            window.paint_quad(fill(
                                bounds(area.origin + point(px(x), px(y)), size(px(w), px(h))),
                                rgb(c),
                            ));
                        };
                        let zones = (width / 5.).floor() as usize;
                        let cell = width / zones as f32;
                        rect(0., 4., width, 14., OUTLINE);
                        for (ch, level) in levels.into_iter().enumerate() {
                            for i in 0..zones {
                                let threshold = (i + 1) as f32 / zones as f32;
                                let lit = level >= threshold && !muted;
                                let c = match (lit, threshold) {
                                    (true, t) if t > 0.94 => 0xff725b,
                                    (true, t) if t > 0.76 => 0xffc05b,
                                    (true, _) => SIGNAL,
                                    (false, t) if t > 0.94 => 0x553839,
                                    (false, t) if t > 0.76 => 0x514839,
                                    (false, _) => 0x33423f,
                                };
                                rect(i as f32 * cell + 1., 5. + ch as f32 * 6., cell - 1., 5., c);
                            }
                        }
                        let rail = width - 10.;
                        for tick in 0..=10 {
                            let x = 5. + (rail * tick as f32 / 10.).round();
                            rect(x, 37., 1., if tick % 5 == 0 { 4. } else { 2. }, DISABLED);
                        }
                        let x = (rail * f32::from(value) / 100.).round();
                        rect(4., 28., rail + 2., 4., OUTLINE);
                        rect(5., 29., x, 2., if muted { DISABLED } else { ACCENT });
                        rect(x, 21., 10., 18., OUTLINE);
                        rect(
                            x + 1.,
                            22.,
                            8.,
                            16.,
                            if dragging { ACCENT } else { 0xc5c9d0 },
                        );
                        rect(x + 1., 22., 8., 1., TEXT);
                        rect(x + 4., 24., 2., 12., 0x484e56);
                    },
                )
                .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, event: &MouseDownEvent, _, cx| {
                    v.drag_volume(event.position.x.into());
                    cx.notify();
                }),
            )
    }

    pub(super) fn transport(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let layout = Layout::new(width);
        let value = self.volume_drag.unwrap_or(self.state.volume);
        let muted = self.volume_drag.is_none() && self.state.muted;
        let level = if muted { 0 } else { value };
        let speaker = if level == 0 {
            Icon::Mute
        } else {
            Icon::Speaker
        };
        let right =
            row()
                .gap(px(5.))
                .child(
                    tool(
                        "sound",
                        if muted {
                            "ミュート解除  M"
                        } else {
                            "ミュート  M"
                        },
                        speaker,
                        muted,
                    )
                    .on_click(cx.listener(|v, _, _, _| v.player.command(Command::Mute))),
                )
                .when(layout.volume > 0., |s| {
                    s.child(self.fader(layout.volume, value, muted, cx))
                })
                .child(
                    button("audio", "音声設定")
                        .w(px(46.))
                        .h(px(32.))
                        .child(
                            number(13.)
                                .text_color(rgb(if muted { ACCENT } else { SUBTLE }))
                                .child(format!("{level}%")),
                        )
                        .tooltip(tooltip("音声設定  /  トラック切替  A"))
                        .on_click(cx.listener(|v, _, _, cx| v.show_settings(Some(2), cx))),
                )
                .when(layout.cc, |s| {
                    s.child(divider(22.).mx(px(3.))).child(
                        tool(
                            "subtitle",
                            "字幕設定  /  トラック切替  S",
                            Icon::Subtitle,
                            self.state.subtitle > 0,
                        )
                        .on_click(cx.listener(|v, _, _, cx| v.show_settings(Some(3), cx))),
                    )
                })
                .when(self.fullscreen, |s| {
                    s.child(
                        tool(
                            "full-settings",
                            "設定  F2",
                            Icon::Sliders,
                            self.page.is_some(),
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.show_settings(v.page.is_none().then_some(0), cx)
                        })),
                    )
                })
                .child(
                    tool(
                        "full",
                        "全画面切替  F",
                        if self.fullscreen {
                            Icon::Contract
                        } else {
                            Icon::Expand
                        },
                        false,
                    )
                    .on_click(|_, window, _| window.toggle_fullscreen()),
                );
        row()
            .w_full()
            .h(px(height(width)))
            .px(px(layout.padding))
            .bg(tint(0x2a2d32, 0x222429))
            .border_t_1()
            .border_color(rgb(0x3e4248))
            .justify_between()
            .child(self.display(layout.display))
            .child(self.transport_keys(&layout, cx))
            .child(right)
    }
}

fn volume_at(x: f32, origin: f32, span: f32) -> u8 {
    ((x - origin) / span.max(1.) * 100.).round().clamp(0., 100.) as u8
}

/// Each pair of LED lanes spans -48 dBFS through full scale.
fn meter_fraction(peak: f32) -> f32 {
    if peak > 0. {
        (1. + 20. * peak.log10() / 48.).clamp(0., 1.)
    } else {
        0.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn output_meter_maps_dbfs_and_handles_silence() {
        assert_eq!(meter_fraction(0.), 0.);
        assert_eq!(meter_fraction(0.001), 0.);
        assert!((meter_fraction(10_f32.powf(-12. / 20.)) - 0.75).abs() < 0.001);
        assert_eq!(meter_fraction(1.), 1.);
    }

    #[test]
    fn fader_rounds_to_whole_percents_and_clamps_a_drag_outside_the_rail() {
        for x in [-1., 0., 20., 75., 130., 500.] {
            let volume = volume_at(x, 20., 110.);
            assert_eq!(
                volume,
                if x <= 20. {
                    0
                } else if x >= 130. {
                    100
                } else {
                    50
                }
            );
        }
    }
}
