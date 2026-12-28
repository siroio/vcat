use super::{Source, View, icons::Icon, pick, theme::*};
use gpui::{
    Context, Div, FontWeight, Window, WindowControlArea, bounds, canvas, div, fill, point,
    prelude::*, px, rgb, size,
};

impl View {
    pub(super) fn titlebar(&self, width: f32, window: &Window, cx: &mut Context<Self>) -> Div {
        let state = &self.state;
        let wide = width >= 860.;
        let mut title = row()
            .w_full()
            .h(px(HEADER))
            .bg(rgb(0x212328))
            .border_b_1()
            .border_color(rgb(OUTLINE))
            .child(
                row()
                    .h_full()
                    .px(px(if wide { 16. } else { 10. }))
                    .window_control_area(WindowControlArea::Drag)
                    .child(wordmark(19.)),
            )
            .child(divider(19.))
            .child(
                row()
                    .gap(px(3.))
                    .px(px(7.))
                    .child(
                        tool("file", "ファイルを開く  Ctrl+O", Icon::File, false).on_click(
                            cx.listener(|_, _, _, cx| pick(cx.entity(), Source::File, cx)),
                        ),
                    )
                    .child(
                        tool(
                            "folder",
                            "フォルダを開く  Ctrl+Shift+O",
                            Icon::Folder,
                            false,
                        )
                        .on_click(cx.listener(|_, _, _, cx| pick(cx.entity(), Source::Folder, cx))),
                    ),
            );
        let has_error = !state.error.is_empty();
        let name = if has_error { &state.error } else { &self.title };
        title = title.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .h_full()
                .flex_1()
                .min_w_0()
                .px(px(8.))
                .gap(px(10.))
                .window_control_area(WindowControlArea::Drag)
                .child(
                    div()
                        .truncate()
                        .min_w_0()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(14.))
                        .text_color(rgb(if has_error { ERROR } else { TEXT }))
                        .child(name.clone()),
                )
                .when(!has_error && state.count > 1 && width >= 712., |s| {
                    s.child(
                        number(12.)
                            .flex_none()
                            .text_color(rgb(MUTED))
                            .child(format!("{:02} / {:02}", state.index, state.count)),
                    )
                }),
        );
        if state.size.0 != 0 && wide {
            let color = if state.native_hdr_active {
                "HDR10"
            } else {
                "SDR"
            };
            let info = format!(
                "{} × {}   ·   {color}   ·   {}",
                state.size.0,
                state.size.1,
                if state.hardware { "GPU" } else { "CPU" }
            );
            title = title.child(
                button("details", "映像設定")
                    .h(px(28.))
                    .px(px(9.))
                    .text_size(px(12.))
                    .font_family(LATIN)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(MUTED))
                    .child(info)
                    .on_click(cx.listener(|v, _, _, cx| v.show_settings(Some(1), cx))),
            );
        }
        title
            .child(
                tool("settings", "設定  F2", Icon::Sliders, self.page.is_some())
                    .mr(px(8.))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.show_settings(v.page.is_none().then_some(0), cx)
                    })),
            )
            .child(divider(19.))
            .child(window_buttons(window))
    }

    pub(super) fn welcome(&self, width: f32, height: f32, cx: &mut Context<Self>) -> Div {
        let compact = height < 305.;
        let small = height < 198.;
        let mut actions = row().gap(px(12.));
        for (id, source, icon, label, keys) in [
            (
                "welcome-file",
                Source::File,
                Icon::File,
                "ファイルを開く",
                "Ctrl+O",
            ),
            (
                "welcome-folder",
                Source::Folder,
                Icon::Folder,
                "フォルダを開く",
                "Ctrl+Shift+O",
            ),
        ] {
            actions = actions.child(
                button_base(id, label)
                    .h(px(if compact { 38. } else { 46. }))
                    .px(px(16.))
                    .gap(px(10.))
                    .bg(tint(0x31343a, 0x292b31))
                    .border_1()
                    .border_color(rgb(0x464950))
                    .hover(|s| s.border_color(rgb(ACCENT)).bg(rgb(0x373a40)))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(icon.draw(19., SUBTLE))
                    .child(label)
                    .when(!compact && width >= 580., |s| {
                        s.child(
                            div()
                                .font_family(LATIN)
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(12.))
                                .ml(px(6.))
                                .text_color(rgb(MUTED))
                                .child(keys),
                        )
                    })
                    .on_click(cx.listener(move |_, _, _, cx| pick(cx.entity(), source, cx))),
            );
        }
        centered()
            .relative()
            .flex_col()
            .size_full()
            .bg(tint(0x16181c, 0x111316))
            .child(
                canvas(
                    |_, _, _| (),
                    |area, _, window, _| {
                        // Quiet registration grid. Keep the center behind the text clear.
                        let (w, h) = (f32::from(area.size.width), f32::from(area.size.height));
                        let nx = (w / 128.).ceil() as i32;
                        let ny = (h / 128.).ceil() as i32;
                        for x in -nx..=nx {
                            for y in -ny..=ny {
                                let (dx, dy) = ((x * 64) as f32, (y * 64) as f32);
                                let dist = (dx / 270.).powi(2) + (dy / 142.).powi(2);
                                if dist < 1. {
                                    continue;
                                }
                                let p = area.origin
                                    + point(px((w / 2. + dx).round()), px((h / 2. + dy).round()));
                                let r = if x % 2 == 0 && y % 2 == 0 { 3. } else { 0. };
                                let ink = rgb(if r > 0. { 0x303338 } else { 0x36393d });
                                window.paint_quad(fill(
                                    bounds(p - point(px(r), px(0.)), size(px(1. + 2. * r), px(1.))),
                                    ink,
                                ));
                                if r > 0. {
                                    window.paint_quad(fill(
                                        bounds(
                                            p - point(px(0.), px(r)),
                                            size(px(1.), px(1. + 2. * r)),
                                        ),
                                        ink,
                                    ));
                                }
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .child(wordmark(if small {
                32.
            } else if compact {
                42.
            } else {
                58.
            }))
            .child(
                div()
                    .text_size(px(if compact { 14. } else { 16. }))
                    .line_height(px(24.))
                    .text_color(rgb(SUBTLE))
                    .mt(px(if compact { 0. } else { 9. }))
                    .mb(px(if small {
                        10.
                    } else if compact {
                        18.
                    } else {
                        28.
                    }))
                    .child("動画やフォルダをここにドロップ"),
            )
            .child(actions)
            .when(!self.state.error.is_empty() && !small, |s| {
                s.child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(ERROR))
                        .max_w_full()
                        .px(px(18.))
                        .mt(px(16.))
                        .truncate()
                        .child(self.state.error.clone()),
                )
            })
    }
}
