use super::{
    TRANSPORT, View,
    icons::Icon,
    ruler::{clock, milliseconds},
    theme::*,
};
use gpui::{
    Context, Div, MouseButton, MouseDownEvent, Role, Stateful, bounds, canvas, div, fill, point,
    prelude::*, px, rgb, size,
};
use vcat_controls::{Command, Dock, Repeat};

impl View {
    fn position_display(&self, width: f32, cx: &Context<Self>) -> Div {
        let state = &self.state;
        let time = self.scrub.unwrap_or(state.position);
        let hours = state.duration >= 3_600_000_000 || time >= 3_600_000_000;
        let review = state.dock == Dock::Review;
        let frame = self.show_frames && !review && self.scrub.is_none();
        let mut value = clock(time, hours);
        if frame {
            value = state.frame.map_or_else(
                || {
                    if state.indexing {
                        "照合中".to_string()
                    } else {
                        "—".to_string()
                    }
                },
                |n| format!("#{n}"),
            );
        } else if review || self.scrub.is_some() {
            value.push_str(&milliseconds(time));
        }
        let show_end = !frame
            && !review
            && self.scrub.is_none()
            && state.duration > 0
            && (width > 635. || !hours);
        row()
            .flex_1()
            .min_w_0()
            .gap(px(7.))
            .child(
                button("time-format", "時間とコマ番号を切替")
                    .h(px(28.))
                    .px(px(5.))
                    .gap(px(8.))
                    .font_family(LATIN)
                    .child(div().text_size(px(14.)).child(value))
                    .when(show_end, |s| {
                        s.child(div().text_color(rgb(0x76808b)).child("/")).child(
                            div()
                                .text_size(px(13.))
                                .text_color(rgb(MUTED))
                                .child(clock(state.duration, hours)),
                        )
                    })
                    .tooltip(tooltip("時間とコマ番号を切替     コマ指定  Ctrl+G"))
                    .on_click(cx.listener(|v, _, _, cx| {
                        if v.state.dock == Dock::Review {
                            v.focus_field = Some(super::dock::Field::Frame);
                        } else {
                            v.show_frames = !v.show_frames;
                            v.player.frame_numbers(v.show_frames);
                        }
                        cx.notify();
                    })),
            )
            .when(width >= 750. && self.cfg().speed != 100, |s| {
                s.child(
                    button("speed", "再生速度")
                        .h(px(26.))
                        .px(px(6.))
                        .text_color(rgb(ACCENT))
                        .child(format!("{:.2}×", f64::from(self.cfg().speed) / 100.))
                        .on_click(cx.listener(|v, _, _, cx| v.show_settings(Some(0), cx)))
                        .tooltip(tooltip("再生速度  [  ]")),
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
                    .on_click(
                        cx.listener(|v, _, _, _| v.player.command(Command::Repeat(Repeat::Off))),
                    ),
                )
            })
    }

    fn transport_keys(&self, width: f32, cx: &Context<Self>) -> Div {
        let state = &self.state;
        let (play, hint) = if state.playing {
            (Icon::Pause, "一時停止  Space")
        } else {
            (Icon::Play, "再生  Space")
        };
        let mut bank = row()
            .h(px(32.))
            .p(px(1.))
            .gap(px(1.))
            .rounded(px(3.))
            .bg(rgb(OUTLINE));
        let files = width >= 660. && state.count > 1;
        for (id, label, icon, command, enabled) in [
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
                true,
            ),
            ("toggle", hint, play, Command::Toggle, true),
            (
                "forward",
                "1コマ進める  →",
                Icon::StepForward,
                Command::Step(1),
                true,
            ),
            (
                "next",
                "次の動画  N",
                Icon::Next,
                Command::Next,
                state.index < state.count,
            ),
        ] {
            if !files && matches!(id, "prev" | "next") {
                continue;
            }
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
            bank = bank.child(
                button_base(id, label)
                    .w(px(if primary {
                        50.
                    } else if width >= 800. {
                        38.
                    } else {
                        34.
                    }))
                    .h_full()
                    .rounded(px(1.5))
                    .bg(rgb(if lit {
                        SIGNAL
                    } else if primary {
                        0x515a63
                    } else {
                        CONTROL
                    }))
                    .child(icon.draw(if primary { 19. } else { 16. }, color))
                    .when(!enabled, |b| b.cursor_default())
                    .when(enabled, |b| {
                        b.hover(move |s| s.bg(rgb(if lit { 0x94e6b4 } else { 0x59636d })))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.focus.focus(w, cx);
                                v.player.command(command.clone())
                            }))
                    })
                    .tooltip(tooltip(label)),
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
            .w(px(width))
            .h(px(30.))
            .flex_none()
            .cursor_pointer()
            .child(
                canvas(
                    move |area, _, _| {
                        range.set((
                            f32::from(area.origin.x) + 4.,
                            f32::from(area.size.width) - 8.,
                        ))
                    },
                    move |area, _, window, _| {
                        let span = f32::from(area.size.width) - 8.;
                        let filled = (span * value as f32 / 100.).round();
                        let at = area.origin + point(px(4.), px(14.));
                        window.paint_quad(fill(bounds(at, size(px(span), px(2.))), rgb(OUTLINE)));
                        if !muted {
                            window.paint_quad(fill(
                                bounds(at, size(px(filled), px(2.))),
                                rgb(if dragging { ACCENT } else { MUTED }),
                            ));
                        }
                        let pos = at + point(px(filled - 2.), px(-5.));
                        window.paint_quad(
                            fill(
                                bounds(pos, size(px(4.), px(12.))),
                                rgb(if muted {
                                    DISABLED
                                } else if dragging {
                                    ACCENT
                                } else {
                                    TEXT
                                }),
                            )
                            .corner_radii(px(1.)),
                        );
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
        let muted = self.volume_drag.is_none() && self.state.muted;
        let speaker = if muted || value == 0 {
            Icon::Mute
        } else {
            Icon::Speaker
        };
        let right =
            row()
                .flex_1()
                .min_w_0()
                .justify_end()
                .gap(px(4.))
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
                            "ミュート解除  M"
                        } else {
                            "ミュート  M     右クリックで音声設定"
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
                        tool("subtitle", "字幕設定  S", Icon::Subtitle, true)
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
                        "全画面  F",
                        if self.fullscreen {
                            Icon::Contract
                        } else {
                            Icon::Expand
                        },
                        false,
                    )
                    .ml(px(if width >= 850. { 12. } else { 4. }))
                    .on_click(|_, w, _| w.toggle_fullscreen()),
                );
        row()
            .w_full()
            .h(px(TRANSPORT))
            .px(px(13.))
            .pb(px(6.))
            .bg(rgb(BG))
            .justify_between()
            .child(self.position_display(width, cx))
            .child(self.transport_keys(width, cx))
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
