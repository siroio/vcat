//! An elapsed-time scale, including for variable frame rates. Seek requests
//! are based on the exact pointer fraction, never on the nearest tick.
use super::{REVIEW_RULER, RULER, View, icons::Icon, theme::*};
use gpui::{
    Context, Div, MouseButton, MouseDownEvent, Role, bounds, canvas, div, fill, point, prelude::*,
    px, rgb, size,
};
use vcat_controls::Dock;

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
    pub(super) fn ruler_height(&self) -> f32 {
        if self.state.dock == Dock::Review {
            REVIEW_RULER
        } else {
            RULER
        }
    }
    pub(super) fn timeline(&self, width: f32, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let duration = self.state.duration;
        let active = duration > 0;
        let span = width - 2. * MARGIN;
        let pos = self.scrub.unwrap_or(self.state.position);
        let playhead = x_at(pos, width, duration).round();
        let review = self.state.dock == Dock::Review;
        let height = self.ruler_height();
        let major = if review { interval(duration, width) } else { 1 };
        let probe = self.scrub.or(self.probe).filter(|_| active);
        let hours = duration >= 3600 * SECOND;
        let details = self.state.review.clone();
        let rail = if review { height - 4. } else { 9. };
        let mut ruler = div()
            .relative()
            .flex_none()
            .w_full()
            .h(px(height))
            .bg(rgb(if review { 0x232830 } else { BG }))
            .overflow_hidden()
            .child(
                canvas(
                    |_, _, _| (),
                    move |area, _, window, _| {
                        let mut paint = |x: f32, y: f32, w: f32, h: f32, c: u32| {
                            window.paint_quad(fill(
                                bounds(area.origin + point(px(x), px(y)), size(px(w), px(h))),
                                rgb(c),
                            ));
                        };
                        paint(MARGIN, rail, span, 2., if review { EDGE } else { 0x161a20 });
                        if !active {
                            return;
                        }
                        paint(MARGIN, rail, (playhead - MARGIN).max(0.), 2., ACCENT);
                        let range = details.span;
                        let ink = if range.active { SIGNAL } else { MUTED };
                        if let (Some(a), Some(b)) = (range.a, range.b)
                            && (review || range.active)
                        {
                            let start = x_at(a, width, duration);
                            let end = x_at(b, width, duration);
                            paint(start, rail - 3., (end - start).max(1.), 2., ink);
                        }
                        if review {
                            let step = (span as f64 * major as f64 / duration as f64) as f32;
                            let divisions = if step > 145. { 10 } else { 5 };
                            let minor = step / divisions as f32;
                            for i in 0..=(span / minor).floor() as usize {
                                let x = (MARGIN + minor * i as f32).round();
                                let len = if i % divisions == 0 { 9. } else { 4. };
                                paint(x, rail - len, 1., len, if len > 5. { MUTED } else { EDGE });
                            }
                            for &(time, _) in details.chapters.iter() {
                                let x = x_at(time, width, duration).round();
                                paint(x, 20., 2., 9., SUBTLE);
                            }
                            for marker in details.markers.iter() {
                                let x = x_at(marker.time, width, duration).round();
                                paint(x - 1., 17., 2., 13., 0xf5c27d);
                                paint(x - 1., 17., 6., 4., 0xf5c27d);
                            }
                        }
                        for (time, is_a) in [(range.a, true), (range.b, false)] {
                            if let Some(t) = time {
                                let x = x_at(t, width, duration).round();
                                paint(x - 1., rail - 8., 2., 11., ink);
                                paint(if is_a { x - 1. } else { x - 5. }, rail - 8., 6., 2., ink);
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            );
        if active && review {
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
                if (x - 6. ..=x + tw + 6.).contains(&playhead)
                    || probe.is_some_and(|p| {
                        (x_at(p, width, duration) - x - tw / 2.).abs() < tw / 2. + 51.
                    })
                {
                    continue;
                }
                ruler = ruler.child(
                    number(12.)
                        .absolute()
                        .top(px(2.))
                        .left(px(x))
                        .w(px(tw))
                        .text_center()
                        .text_color(rgb(MUTED))
                        .child(txt),
                );
            }
            ruler = ruler.child(
                Icon::Head
                    .draw(11., TEXT)
                    .absolute()
                    .top(px(3.))
                    .left(px(playhead - 5.5)),
            );
        }
        if active {
            ruler = ruler.child(
                div()
                    .absolute()
                    .left(px(playhead - if review { 0.5 } else { 2. }))
                    .top(px(if review { 11. } else { 5. }))
                    .w(px(if review { 1. } else { 4. }))
                    .h(px(if review { 21. } else { 10. }))
                    .rounded(px(1.))
                    .bg(rgb(TEXT)),
            );
        }
        if let Some(us) = probe {
            let x = x_at(us, width, duration).round();
            let text = clock(us, hours) + &milliseconds(us);
            let tw = text.len() as f32 * 7.5 + 12.;
            let left = (x - tw / 2.).clamp(4., width - 4. - tw);
            ruler = ruler.child(
                number(12.)
                    .absolute()
                    .left(px(left))
                    .top(px(1.))
                    .w(px(tw))
                    .line_height(px(16.))
                    .text_center()
                    .bg(rgb(TEXT))
                    .text_color(rgb(OUTLINE))
                    .rounded(px(2.))
                    .child(text),
            );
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
