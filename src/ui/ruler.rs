//! An elapsed-time scale, including for variable frame rates. Seek requests
//! are based on the exact pointer fraction, never on the nearest tick.
use super::{RULER, View, icons::Icon, theme::*};
use gpui::{
    Context, Div, MouseButton, MouseDownEvent, Role, bounds, canvas, div, fill, point, prelude::*,
    px, rgb, size,
};

const SECOND: i64 = 1_000_000;
const MARGIN: f32 = 16.;

pub(super) fn clock(us: i64, hours: bool) -> String {
    let s = us.max(0) / SECOND;
    if hours || s >= 3600 {
        format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

pub(super) fn milliseconds(us: i64) -> String {
    format!(".{:03}", us.max(0) / 1000 % 1000)
}

pub(super) fn time_at(x: f32, width: f32, duration: i64) -> i64 {
    let span = f64::from((width - 2. * MARGIN).max(1.));
    (duration.max(0) as f64 * (f64::from(x - MARGIN) / span).clamp(0., 1.)).round() as i64
}

fn x_at(time: i64, width: f32, duration: i64) -> f32 {
    let fraction = (time as f64 / duration.max(1) as f64).clamp(0., 1.);
    MARGIN + (width - 2. * MARGIN) * fraction as f32
}

fn interval(duration: i64, width: f32) -> i64 {
    let slots = ((width - 2. * MARGIN) / 94.).floor().max(1.) as i64;
    let step = duration.max(1) / slots;
    for ms in [
        10, 20, 50, 100, 200, 250, 500, 1000, 2000, 5000, 10_000, 15_000, 20_000, 30_000, 60_000,
        120_000, 300_000, 600_000, 900_000, 1_200_000, 1_800_000, 3_600_000,
    ] {
        if ms * 1000 >= step {
            return ms * 1000;
        }
    }
    let hour = 3600 * SECOND;
    (step / hour + 1).saturating_mul(hour)
}

impl View {
    pub(super) fn timeline(&self, width: f32, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let duration = self.state.duration;
        let active = duration > 0;
        let span = width - 2. * MARGIN;
        let pos = self.scrub.unwrap_or(self.state.position);
        let playhead = x_at(pos, width, duration).round();
        let major = interval(duration, width);
        let step = if active {
            (span as f64 * major as f64 / duration as f64) as f32
        } else {
            112.
        };
        let probe = self.scrub.or(self.probe).filter(|_| active);
        let hours = duration >= 3600 * SECOND;
        let details = self.state.review.clone();
        let mut ruler = div()
            .relative()
            .flex_none()
            .w_full()
            .h(px(RULER))
            .bg(rgb(0x1a1c20))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| (),
                    move |area, _, window, _| {
                        let paint = |window: &mut gpui::Window,
                                     x: f32,
                                     y: f32,
                                     w: f32,
                                     h: f32,
                                     color: u32| {
                            window.paint_quad(fill(
                                bounds(area.origin + point(px(x), px(y)), size(px(w), px(h))),
                                rgb(color),
                            ));
                        };
                        let divisions = if step > 132. { 10 } else { 5 };
                        let minor = step / divisions as f32;
                        let ticks = (span / minor).round() as usize;
                        for i in 0..=ticks {
                            let x = (MARGIN + minor * i as f32).round();
                            if x > width - MARGIN {
                                break;
                            }
                            let (len, ink) = if i % divisions == 0 {
                                (12., 0x767b83)
                            } else if i % 5 == 0 {
                                (8., 0x5c6169)
                            } else {
                                (5., 0x454950)
                            };
                            paint(
                                window,
                                x,
                                RULER - 4. - len,
                                1.,
                                len,
                                if active { ink } else { RULE },
                            );
                        }
                        paint(window, MARGIN, RULER - 4., span, 3., 0x41454c);
                        if active {
                            paint(
                                window,
                                MARGIN,
                                RULER - 4.,
                                (playhead - MARGIN).max(0.),
                                3.,
                                ACCENT,
                            );
                            let range = details.span;
                            let ink = if range.active { SIGNAL } else { MUTED };
                            if let (Some(a), Some(b)) = (range.a, range.b) {
                                let start = x_at(a, width, duration);
                                let end = x_at(b, width, duration);
                                paint(window, start, RULER - 9., (end - start).max(1.), 3., ink);
                            }
                            for (time, is_a) in [(range.a, true), (range.b, false)] {
                                if let Some(time) = time {
                                    let x = x_at(time, width, duration).round();
                                    paint(window, x - 1., 17., 2., RULER - 18., ink);
                                    paint(
                                        window,
                                        if is_a { x - 1. } else { x - 6. },
                                        17.,
                                        7.,
                                        3.,
                                        ink,
                                    );
                                }
                            }
                            for &(time, _) in details.chapters.iter() {
                                let x = x_at(time, width, duration).round();
                                paint(window, x - 1., 21., 2., 9., SUBTLE);
                            }
                            for marker in details.markers.iter() {
                                let x = x_at(marker.time, width, duration).round();
                                paint(window, x - 1., 17., 2., 14., 0x78bcf7);
                                paint(window, x - 1., 17., 7., 5., 0x78bcf7);
                            }
                        }
                        paint(window, 0., RULER - 1., width, 1., OUTLINE);
                    },
                )
                .absolute()
                .size_full(),
            );
        if active {
            for i in 0..=duration / major {
                let us = major * i;
                let x = x_at(us, width, duration).round();
                let txt = if major < SECOND {
                    clock(us, false) + &milliseconds(us)
                } else {
                    clock(us, hours)
                };
                let tw = txt.len() as f32 * 7. + 5.;
                let x = (x - tw / 2.).clamp(MARGIN, width - MARGIN - tw);
                if playhead >= x - 7. && playhead <= x + tw + 7. {
                    continue;
                }
                ruler = ruler.child(
                    number(11.)
                        .absolute()
                        .top(px(3.))
                        .left(px(x))
                        .w(px(tw))
                        .text_center()
                        .text_color(rgb(MUTED))
                        .child(txt),
                );
            }
            ruler = ruler
                .child(
                    div()
                        .absolute()
                        .left(px(playhead - 1.))
                        .top(px(9.))
                        .w(px(2.))
                        .h(px(RULER - 10.))
                        .bg(rgb(ACCENT)),
                )
                .child(
                    Icon::Head
                        .draw(14., ACCENT)
                        .absolute()
                        .top(px(2.))
                        .left(px(playhead - 7.)),
                );
            if let Some(us) = probe {
                let x = x_at(us, width, duration).round();
                let label = clock(us, hours) + &milliseconds(us);
                let tw = label.len() as f32 * 7.6 + 16.;
                let left = (x - tw / 2.).clamp(4., width - 4. - tw);
                ruler = ruler
                    .child(
                        div()
                            .absolute()
                            .left(px(x))
                            .top(px(21.))
                            .w(px(1.))
                            .h(px(13.))
                            .bg(rgb(TEXT)),
                    )
                    .child(
                        number(12.)
                            .absolute()
                            .left(px(left))
                            .top(px(1.))
                            .w(px(tw))
                            .line_height(px(21.))
                            .text_center()
                            .bg(rgb(0xedeff2))
                            .text_color(rgb(0x141619))
                            .rounded(px(3.))
                            .child(label),
                    );
            }
        }
        div()
            .id("timeline")
            .flex_none()
            .role(Role::Slider)
            .aria_label("再生位置")
            .when(active, |s| s.cursor_pointer())
            .on_hover(cx.listener(|v, inside, _, cx| {
                if !*inside && v.probe.take().is_some() {
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, event: &MouseDownEvent, _, cx| {
                    if v.state.duration > 0 {
                        v.scrub = Some(time_at(event.position.x.into(), width, v.state.duration));
                        cx.notify();
                    }
                }),
            )
            .child(ruler)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ruler_round_trip_and_clamping() {
        for w in [540., 1120., 3840.] {
            for duration in [41_708, 14 * SECOND, 3661 * SECOND, 48 * 3600 * SECOND] {
                assert_eq!(time_at(-1., w, duration), 0);
                assert_eq!(time_at(w + 4., w, duration), duration);
                assert_eq!(time_at(w / 2., w, duration), duration / 2);
                let us = duration / 7;
                assert!(
                    (time_at(x_at(us, w, duration), w, duration) - us).abs()
                        <= (duration / 10_000_000).max(1)
                );
                assert!(duration / interval(duration, w) <= (w / 90.) as i64);
            }
        }
    }

    #[test]
    fn timecode_is_stable_while_the_hours_or_milliseconds_change() {
        assert_eq!(clock(1_000_111, true), "00:00:01");
        assert_eq!(milliseconds(1_000_111), ".000");
        assert_eq!(clock(3_661_999_999, false), "01:01:01");
        assert_eq!(milliseconds(3_661_999_999), ".999");
        assert_eq!(clock(-20_000, false), "00:00");
    }
}
