use super::icons::Icon;
use gpui::{
    AnyView, App, Background, Context, Div, FontWeight, Render, ScrollHandle, Stateful, Window,
    WindowControlArea, bounds, canvas, div, fill, linear_color_stop, linear_gradient, point,
    prelude::*, px, rgb, size,
};

pub(super) const BG: u32 = 0x27282a;
pub(super) const PANEL: u32 = 0x343537;
pub(super) const INSET: u32 = 0x1c1d1f;
pub(super) const OUTLINE: u32 = 0x141517;
pub(super) const RULE: u32 = 0x47484b;
pub(super) const CONTROL: u32 = 0x48494c;
pub(super) const EDGE: u32 = 0x5c5e61;
pub(super) const HOVER: u32 = 0x57595c;
pub(super) const TEXT: u32 = 0xebebec;
pub(super) const SUBTLE: u32 = 0xd0d1d3;
pub(super) const MUTED: u32 = 0xa6a7ab;
pub(super) const DISABLED: u32 = 0x797b7e;
pub(super) const ACCENT: u32 = 0xf0b568;
pub(super) const SELECTED: u32 = 0x504637;
pub(super) const ERROR: u32 = 0xff9985;
pub(super) const SIGNAL: u32 = 0x93cc83;

#[cfg(windows)]
pub(super) const JP: &str = "Yu Gothic UI";
#[cfg(windows)]
pub(super) const LATIN: &str = "Segoe UI";
#[cfg(windows)]
pub(super) const MONO: &str = "Consolas";
#[cfg(target_os = "macos")]
pub(super) const JP: &str = "Hiragino Sans";
#[cfg(target_os = "macos")]
pub(super) const LATIN: &str = ".SystemUIFont";
#[cfg(target_os = "macos")]
pub(super) const MONO: &str = "Menlo";
pub(super) const HEADER: f32 = 30.;

pub(super) fn surface() -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(rgb(BG))
        .font_family(JP)
        .font_weight(FontWeight::NORMAL)
        .text_size(px(13.))
        .line_height(px(17.))
        .text_color(rgb(TEXT))
}

pub(super) fn row() -> Div {
    div().flex().items_center().flex_none()
}

pub(super) fn centered() -> Div {
    row().justify_center()
}

pub(super) fn number(size: f32) -> Div {
    div()
        .font_family(MONO)
        .font_weight(FontWeight::NORMAL)
        .text_size(px(size))
        .line_height(px(size + 4.))
        .whitespace_nowrap()
}

pub(super) fn divider(h: f32) -> Div {
    div().w(px(1.)).h(px(h)).flex_none().bg(rgb(RULE))
}

pub(super) fn scroll_indicator(
    scroll: ScrollHandle,
    top: f32,
    bottom: f32,
    right: f32,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |area, _, window, _| {
            let range = scroll.max_offset().y;
            let height = area.size.height;
            if range <= px(0.) || height <= px(0.) {
                return;
            }
            let thumb = (height * (height / (height + range)))
                .max(px(20.))
                .min(height);
            let offset = (height - thumb) * (-scroll.offset().y / range).clamp(0., 1.);
            window.paint_quad(
                fill(
                    bounds(
                        area.origin + point(px(0.), offset),
                        size(area.size.width, thumb),
                    ),
                    rgb(0x696e77),
                )
                .corner_radii(px(2.)),
            );
        },
    )
    .absolute()
    .right(px(right))
    .top(px(top))
    .bottom(px(bottom))
    .w(px(4.))
}

pub(super) fn tint(top: u32, bottom: u32) -> Background {
    linear_gradient(
        180.,
        linear_color_stop(rgb(top), 0.),
        linear_color_stop(rgb(bottom), 1.),
    )
}

pub(super) fn button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
) -> Stateful<Div> {
    button_base(id, label).hover(|s| s.bg(rgb(HOVER)))
}

pub(super) fn button_base(
    id: impl Into<gpui::ElementId>,
    label: impl Into<gpui::SharedString>,
) -> Stateful<Div> {
    centered()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label.into())
        .cursor_pointer()
        .rounded(px(2.))
        .text_color(rgb(TEXT))
        .active(|s| s.bg(rgb(INSET)))
}

pub(super) fn tool(
    id: &'static str,
    label: impl Into<gpui::SharedString>,
    glyph: Icon,
    active: bool,
) -> Stateful<Div> {
    let label = label.into();
    button(id, label.clone())
        .size(px(25.))
        .when(active, |s| s.bg(rgb(SELECTED)))
        .child(glyph.draw(16., if active { ACCENT } else { SUBTLE }))
        .tooltip(tooltip(label))
}

/// The selected tab joins the panel below it without a second heading.
pub(super) fn tab(id: impl Into<gpui::ElementId>, label: &'static str, on: bool) -> Stateful<Div> {
    button_base(id, label)
        .role(gpui::Role::Tab)
        .aria_selected(on)
        .rounded_none()
        .h_full()
        .px(px(13.))
        .border_r_1()
        .border_color(rgb(OUTLINE))
        .bg(rgb(if on { PANEL } else { BG }))
        .when(!on, |s| s.border_b_1().hover(|s| s.bg(rgb(CONTROL))))
        .text_color(rgb(if on { TEXT } else { MUTED }))
        .child(label)
}

pub(super) fn push_button(id: impl Into<gpui::ElementId>, label: &'static str) -> Stateful<Div> {
    button(id, label)
        .h(px(24.))
        .px(px(9.))
        .border_1()
        .border_color(rgb(OUTLINE))
        .bg(tint(0x515255, 0x414245))
}

pub(super) fn window_buttons(window: &Window) -> Div {
    use WindowControlArea::*;
    let maximize = if window.is_maximized() {
        Icon::Restore
    } else {
        Icon::Maximize
    };
    let mut controls = row().h_full();
    for (id, area, icon, label) in [
        ("minimize", Min, Icon::Minimize, "最小化"),
        ("maximize", Max, maximize, "最大化・元に戻す"),
        ("close", Close, Icon::Close, "閉じる"),
    ] {
        // The platform performs the native action, including Windows Snap Layouts.
        controls = controls.child(
            centered()
                .id(id)
                .role(gpui::Role::Button)
                .aria_label(label)
                .window_control_area(area)
                .w(px(39.))
                .h_full()
                .hover(move |s| s.bg(rgb(if area == Close { 0xc13b34 } else { HOVER })))
                .child(icon.draw(12., SUBTLE)),
        );
    }
    controls
}

struct Tip(gpui::SharedString);

pub(super) fn tooltip(
    text: impl Into<gpui::SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |_, cx| cx.new(|_| Tip(text.clone())).into()
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .bg(rgb(0x101114))
            .border_1()
            .border_color(rgb(0x52565e))
            .rounded(px(2.))
            .font_family(JP)
            .text_size(px(13.))
            .line_height(px(19.))
            .font_weight(FontWeight::NORMAL)
            .text_color(rgb(TEXT))
            .px(px(8.))
            .py(px(3.))
            .max_w(px(460.))
            .child(self.0.clone())
    }
}
