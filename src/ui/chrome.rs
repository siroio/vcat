use super::{Source, View, icons::Icon, pick, theme::*};
use gpui::{Context, Div, MouseButton, Window, WindowControlArea, div, prelude::*, px, rgb};
use vcat_controls::{Dock, InputAction, Review};

impl View {
    pub(super) fn titlebar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let state = &self.state;
        let active = state.size.0 != 0;
        let (text, color) = if !state.error.is_empty() {
            (state.error.as_str(), ERROR)
        } else if self.notice_until.is_some() && !state.notice.1.is_empty() {
            (state.notice.1.as_ref(), ACCENT)
        } else if active {
            (self.title.as_str(), TEXT)
        } else if self.opening_media {
            ("", SUBTLE)
        } else {
            ("vcat", SUBTLE)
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
                    .pl(px(if cfg!(target_os = "macos") { 82. } else { 9. }))
                    .pr(px(8.))
                    .gap(px(7.))
                    .window_control_area(WindowControlArea::Drag)
                    .when(active, |s| s.child(Icon::Mark.draw(15., SUBTLE)))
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
                        self.key_hint("ファイルを開く", InputAction::OpenFile)
                            + "     右クリックでフォルダー",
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
                        self.key_hint("再生リスト", InputAction::Playlist)
                            + "     "
                            + &self.key_hint("レビュー", InputAction::Review),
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
                tool(
                    "settings",
                    self.key_hint("設定", InputAction::Settings),
                    Icon::Sliders,
                    self.page.is_some(),
                )
                .on_click(
                    cx.listener(|v, _, _, cx| v.show_settings(v.page.is_none().then_some(0), cx)),
                ),
            )
            .when(cfg!(windows), |row| {
                row.child(divider(14.).mx(px(6.)))
                    .child(window_buttons(window))
            })
            .when(cfg!(target_os = "macos"), |row| row.pr(px(8.)))
    }

    pub(super) fn welcome(&self, cx: &mut Context<Self>) -> Div {
        let mut commands = row()
            .h(px(32.))
            .w_full()
            .bg(rgb(BG))
            .border_t_1()
            .border_color(rgb(OUTLINE))
            .px(px(5.));
        for (id, source, label, tip) in [
            (
                "welcome-file",
                Source::File,
                "ファイルを開く…",
                self.key_hint("ファイルを開く", InputAction::OpenFile),
            ),
            (
                "welcome-folder",
                Source::Folder,
                "フォルダーを開く…",
                self.key_hint("フォルダーを開く", InputAction::OpenFolder),
            ),
        ] {
            commands = commands.child(
                button(id, tip.clone())
                    .h(px(24.))
                    .px(px(8.))
                    .text_color(rgb(SUBTLE))
                    .child(label)
                    .tooltip(tooltip(tip))
                    .on_click(cx.listener(move |_, _, _, cx| pick(cx.entity(), source, cx))),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0x101113))
            .child(
                centered()
                    .id("open-stage")
                    .flex_1()
                    .min_h_0()
                    .child(Icon::Mark.draw(56., 0x202123))
                    .on_click(cx.listener(|_, event: &gpui::ClickEvent, _, cx| {
                        if event.click_count() == 2 {
                            pick(cx.entity(), Source::File, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|_, _, _, cx| pick(cx.entity(), Source::Folder, cx)),
                    ),
            )
            .child(commands)
    }
}
