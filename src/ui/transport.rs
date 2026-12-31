use super::{
    TRANSPORT, View,
    icons::Icon,
    input::RewindSource,
    ruler::{clock, milliseconds},
    theme::*,
};
use gpui::{
    Context, Div, MouseButton, MouseDownEvent, Role, Stateful, bounds, canvas, div, fill, point,
    prelude::*, px, rgb, size,
};
use vcat_controls::{Command, Dock, InputAction, Repeat};

impl View {
    fn position_display(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let state = &self.state;
        let time = self.scrub.unwrap_or(state.position);
        let hours = state.duration >= 3_600_000_000 || time >= 3_600_000_000;
        let review = state.dock == Dock::Review;
        let frame = self.show_frames && !review;
        let value = if frame {
            state.frame.map_or_else(
                || {
                    if state.indexing {
                        "照合中".into()
                    } else {
                        "—".into()
                    }
                },
                |n| format!("#{n}"),
            )
        } else if review {
            clock(time, hours) + &milliseconds(time)
        } else {
            clock(time, hours)
        };
        let hint = self.key_hint(
            if review {
                "コマ番号を指定"
            } else {
                "時間とコマ番号を切替     コマ指定"
            },
            InputAction::GoToFrame,
        );
        let digits = if frame {
            10
        } else {
            (if hours { 8 } else { 5 }) + if review { 4 } else { 0 }
        };
        let display = button("time-format", hint.clone())
            .w(px(14. + digits as f32 * 8.5))
            .h(px(25.))
            .ml(px(7.))
            .bg(rgb(INSET))
            .border_1()
            .border_color(rgb(OUTLINE))
            .child(number(15.).max_w_full().truncate().child(value))
            .tooltip(tooltip(hint))
            .on_click(cx.listener(|v, _, _, cx| {
                if v.state.dock == Dock::Review {
                    v.focus_field = Some(super::dock::Field::Frame);
                } else {
                    v.show_frames = !v.show_frames;
                    v.player.frame_numbers(v.show_frames);
                }
                cx.notify();
            }));
        let mut strip = row().flex_1().min_w_0().child(display);
        if !review {
            strip = strip.child(self.timeline(width, cx));
            if !frame && state.duration > 0 && (width >= 640. || !hours) {
                strip = strip.child(
                    number(13.)
                        .text_color(rgb(SUBTLE))
                        .child(clock(state.duration, hours)),
                );
            }
        }
        strip
            .when(width >= 750. && self.cfg().speed != 100, |s| {
                s.child(
                    button("speed", "再生速度")
                        .h(px(24.))
                        .ml(px(5.))
                        .px(px(4.))
                        .font_family(LATIN)
                        .text_color(rgb(ACCENT))
                        .child(format!("{:.2}×", f64::from(self.cfg().speed) / 100.))
                        .on_click(cx.listener(|v, _, _, cx| v.show_settings(Some(0), cx)))
                        .tooltip(tooltip(
                            self.key_hint("減速", Command::SpeedDown)
                                + "     "
                                + &self.key_hint("加速", Command::SpeedUp),
                        )),
                )
            })
            .when(width >= 750. && state.repeat != Repeat::Off, |s| {
                s.child(
                    tool(
                        "repeat",
                        "リピートを解除",
                        if state.repeat == Repeat::One {
                            Icon::LoopOne
                        } else {
                            Icon::Loop
                        },
                        true,
                    )
                    .ml(px(4.))
                    .on_click(
                        cx.listener(|v, _, _, _| v.player.command(Command::Repeat(Repeat::Off))),
                    ),
                )
            })
    }

    fn transport_keys(&self, width: f32, cx: &Context<Self>) -> Div {
        let state = &self.state;
        let (play, hint) = if state.playing {
            (Icon::Pause, "一時停止")
        } else {
            (Icon::Play, "再生")
        };
        let mut bank = row()
            .h(px(26.))
            .p(px(1.))
            .gap(px(1.))
            .rounded(px(2.))
            .bg(rgb(OUTLINE));
        let files = width >= 660. && state.count > 1;
        for (id, label, icon, command, enabled) in [
            (
                "prev",
                "前の動画",
                Icon::Previous,
                Command::Prev,
                state.index > 1,
            ),
            ("back", "1コマ戻す", Icon::StepBack, Command::Step(-1), true),
            ("toggle", hint, play, Command::Toggle, true),
            (
                "forward",
                "1コマ進める",
                Icon::StepForward,
                Command::Step(1),
                true,
            ),
            (
                "next",
                "次の動画",
                Icon::Next,
                Command::Next,
                state.index < state.count,
            ),
        ] {
            if !files && matches!(id, "prev" | "next") {
                continue;
            }
            let hint = self.key_hint(label, command.clone());
            let rewind = command == Command::Step(-1);
            let primary = id == "toggle";
            let lit = primary && state.playing;
            let color = if lit {
                0x14291e
            } else if !enabled {
                DISABLED
            } else if primary {
                TEXT
            } else {
                SUBTLE
            };
            let w = if primary {
                39.
            } else if width >= 800. {
                31.
            } else {
                27.
            };
            let face = if lit {
                tint(0x9ad78d, 0x77b96e)
            } else if primary {
                tint(0x696a6e, 0x505155)
            } else {
                tint(0x505154, 0x3e3f42)
            };
            bank = bank.child(
                button_base(id, label)
                    .w(px(w))
                    .h_full()
                    .rounded(px(1.))
                    .bg(face)
                    .child(icon.draw(if primary { 16. } else { 14. }, color))
                    .when(!enabled, |b| b.cursor_default())
                    .when(enabled, |b| {
                        b.hover(move |s| s.bg(rgb(if lit { 0xb0e2a4 } else { 0x68696c })))
                            .when(rewind, |b| {
                                b.on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|v, _, w, cx| {
                                        v.focus.focus(w, cx);
                                        v.begin_rewind(RewindSource::Button);
                                    }),
                                )
                            })
                            .on_click(cx.listener(move |v, event, w, cx| {
                                if rewind && matches!(event, gpui::ClickEvent::Mouse(_)) {
                                    v.release_back_button();
                                    return;
                                }
                                v.focus.focus(w, cx);
                                v.player.command(command.clone())
                            }))
                    })
                    .tooltip(tooltip(hint)),
            );
        }
        bank
    }
    pub(super) fn drag_volume(&mut self, x: f32) {
        let (origin, span) = self.fader.get();
        let target = volume_at(x, origin, span);
        if self.volume_drag != Some(target) {
            self.player.command(Command::Volume(target));
            self.volume_drag = Some(target);
        }
    }
    fn fader(&self, width: f32, value: u8, muted: bool, cx: &Context<Self>) -> Stateful<Div> {
        let range = self.fader.clone();
        let dragging = self.volume_drag.is_some();
        div()
            .id("gain")
            .role(Role::Slider)
            .aria_label(format!("音量 {value}%"))
            .aria_numeric_value(f64::from(value))
            .w(px(width))
            .h(px(30.))
            .flex_none()
            .cursor_pointer()
            .child(
                canvas(
                    move |area, _, _| {
                        range.set((
                            f32::from(area.origin.x) + 7.,
                            f32::from(area.size.width) - 14.,
                        ))
                    },
                    move |area, _, window, _| {
                        let span = f32::from(area.size.width) - 14.;
                        let filled = (span * value as f32 / 100.).round();
                        let at = area.origin + point(px(7.), px(13.));
                        let mut paint = |x, y, w, h, color| {
                            window.paint_quad(fill(
                                bounds(at + point(px(x), px(y)), size(px(w), px(h))),
                                rgb(color),
                            ));
                        };
                        paint(0., 1., span, 4., RULE);
                        paint(0., 0., span, 4., OUTLINE);
                        if !muted {
                            paint(0., 1., filled, 2., if dragging { ACCENT } else { MUTED });
                        }
                        paint(filled - 6., -6., 12., 16., OUTLINE);
                        paint(
                            filled - 5.,
                            -5.,
                            10.,
                            14.,
                            if muted { DISABLED } else { SUBTLE },
                        );
                        paint(filled - 5., -5., 10., 1., if muted { MUTED } else { TEXT });
                        paint(filled - 1., -5., 2., 14., CONTROL);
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
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|v, _, _, cx| v.show_settings(Some(2), cx)),
            )
            .tooltip(tooltip("音量     右クリックで音声設定"))
    }
    pub(super) fn transport(&self, width: f32, cx: &mut Context<Self>) -> Div {
        let value = self.volume_drag.unwrap_or(self.state.volume);
        let muted = self.state.muted
            && (self.volume_drag.is_none() || !self.cfg().options.unmute_on_adjust);
        let speaker = if muted || value == 0 {
            Icon::Mute
        } else {
            Icon::Speaker
        };
        let right =
            row()
                .ml(px(7.))
                .gap(px(2.))
                .child(divider(16.).mr(px(4.)))
                .when(self.volume_drag.is_some() && width >= 700., |s| {
                    s.child(
                        number(13.)
                            .text_color(rgb(ACCENT))
                            .child(format!("{value}%")),
                    )
                })
                .child(
                    tool(
                        "sound",
                        if muted {
                            self.key_hint("ミュート解除", Command::Mute)
                        } else {
                            self.key_hint("ミュート", Command::Mute) + "     右クリックで音声設定"
                        },
                        speaker,
                        muted,
                    )
                    .on_click(cx.listener(|v, _, _, _| v.player.command(Command::Mute)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|v, _, _, cx| v.show_settings(Some(2), cx)),
                    ),
                )
                .when(width >= 660., |s| {
                    s.child(self.fader(if width >= 900. { 86. } else { 64. }, value, muted, cx))
                })
                .when(self.state.subtitle > 0 && width >= 810., |s| {
                    s.child(
                        tool(
                            "subtitle",
                            self.key_hint("字幕設定", Command::Settings(Some(3))),
                            Icon::Subtitle,
                            true,
                        )
                        .on_click(cx.listener(|v, _, _, cx| v.show_settings(Some(3), cx))),
                    )
                })
                .when(self.fullscreen, |s| {
                    s.child(
                        tool(
                            "full-settings",
                            self.key_hint("設定", InputAction::Settings),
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
                        self.key_hint("全画面", InputAction::Fullscreen),
                        if self.fullscreen {
                            Icon::Contract
                        } else {
                            Icon::Expand
                        },
                        false,
                    )
                    .ml(px(if width >= 850. { 6. } else { 2. }))
                    .on_click(|_, w, _| w.toggle_fullscreen()),
                );
        row()
            .w_full()
            .h(px(TRANSPORT))
            .px(px(7.))
            .bg(rgb(BG))
            .child(self.transport_keys(width, cx))
            .child(self.position_display(width, cx))
            .child(right)
    }
}

fn volume_at(x: f32, origin: f32, span: f32) -> u8 {
    ((x - origin) / span.max(1.) * 100.).round().clamp(0., 100.) as u8
}

/// The meter in audio preferences spans -48 dBFS through full scale.
pub(super) fn meter_fraction(peak: f32) -> f32 {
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
