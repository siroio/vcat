use super::{Source, View, icons::Icon, pick, theme::*};
use gpui::{
    Context, Div, FontWeight, MouseButton, Window, WindowControlArea, div, prelude::*, px, rgb,
};
use vcat_controls::{Dock, Review};

impl View {
    pub(super) fn titlebar(&self, _width: f32, window: &Window, cx: &mut Context<Self>) -> Div {
        let state = &self.state;
        let active = state.size.0 != 0;
        let (text, color) = if !state.error.is_empty() {
            (state.error.as_str(), ERROR)
        } else if self.notice_until.is_some() && !state.notice.1.is_empty() {
            (state.notice.1.as_ref(), ACCENT)
        } else if active {
            (self.title.as_str(), TEXT)
        } else {
            ("", SUBTLE)
        };
        row()
            .w_full()
            .h(px(HEADER))
            .bg(rgb(BG))
            .border_b_1()
            .border_color(rgb(OUTLINE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .pl(px(13.))
                    .pr(px(20.))
                    .gap(px(10.))
                    .window_control_area(WindowControlArea::Drag)
                    .when(active, |s| s.child(Icon::Mark.draw(16., ACCENT)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(rgb(color))
                            .child(text.to_owned()),
                    ),
            )
            .when(active, |s| {
                s.child(
                    tool(
                        "open",
                        "ファイルを開く  Ctrl+O     右クリックでフォルダー",
                        Icon::Folder,
                        false,
                    )
                    .on_click(cx.listener(|_, _, _, cx| pick(cx.entity(), Source::File, cx)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|_, _, _, cx| pick(cx.entity(), Source::Folder, cx)),
                    ),
                )
                .child(
                    tool(
                        "side",
                        "再生リスト  F3     レビュー  F4",
                        Icon::SidePanel,
                        state.dock != Dock::Off,
                    )
                    .on_click(cx.listener(|v, _, _, _| {
                        v.review(Review::Panel(if v.state.dock == Dock::Off {
                            v.last_dock
                        } else {
                            Dock::Off
                        }))
                    })),
                )
            })
            .child(
                tool("settings", "設定  F2", Icon::Sliders, self.page.is_some()).on_click(
                    cx.listener(|v, _, _, cx| v.show_settings(v.page.is_none().then_some(0), cx)),
                ),
            )
            .child(divider(15.).mx(px(9.)))
            .child(window_buttons(window))
    }

    pub(super) fn welcome(&self, width: f32, height: f32, cx: &mut Context<Self>) -> Div {
        let compact = width < 340. || height < 260.;
        // No idle transport or telemetry. The whole surface accepts drops.
        let mut actions = row().gap(px(8.));
        for (id, source, icon, label, tip) in [
            (
                "welcome-file",
                Source::File,
                Icon::File,
                "ファイルを開く",
                "ファイルを開く  Ctrl+O",
            ),
            (
                "welcome-folder",
                Source::Folder,
                Icon::Folder,
                "フォルダー",
                "フォルダーを開く  Ctrl+Shift+O",
            ),
        ] {
            actions = actions.child(
                button(id, tip)
                    .h(px(34.))
                    .gap(px(8.))
                    .px(px(if compact { 10. } else { 15. }))
                    .bg(rgb(CONTROL))
                    .border_1()
                    .border_color(rgb(EDGE))
                    .child(icon.draw(16., SUBTLE))
                    .child(if width < 312. && id == "welcome-file" {
                        "ファイル"
                    } else {
                        label
                    })
                    .tooltip(tooltip(tip))
                    .on_click(cx.listener(move |_, _, _, cx| pick(cx.entity(), source, cx))),
            );
        }
        centered()
            .flex_col()
            .size_full()
            .bg(rgb(INSET))
            .gap(px(if compact { 18. } else { 28. }))
            .child(wordmark(if compact { 26. } else { 34. }))
            .child(actions)
            .font_weight(FontWeight::NORMAL)
    }
}
