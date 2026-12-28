use super::icons::Icon;
use gpui::{
    AnyView, App, Background, Context, Div, FontWeight, Render, ScrollHandle, Stateful, Window,
    WindowControlArea, bounds, canvas, div, fill, linear_color_stop, linear_gradient, point,
    prelude::*, px, rgb, size,
};

pub(super) const BG: u32 = 0x181a1e;
pub(super) const PANEL: u32 = 0x24262b;
pub(super) const INSET: u32 = 0x141619;
pub(super) const OUTLINE: u32 = 0x111316;
pub(super) const RULE: u32 = 0x393c42;
pub(super) const HOVER: u32 = 0x41454c;
pub(super) const TEXT: u32 = 0xeef0f3;
pub(super) const SUBTLE: u32 = 0xc1c5cc;
pub(super) const MUTED: u32 = 0x9ea4ae;
pub(super) const DISABLED: u32 = 0x696e76;
pub(super) const ACCENT: u32 = 0xffab55;
pub(super) const SELECTED: u32 = 0x433428;
pub(super) const ERROR: u32 = 0xff928b;
pub(super) const SIGNAL: u32 = 0x6dd6ac;

pub(super) const JP: &str = "Yu Gothic UI";
pub(super) const LATIN: &str = "Segoe UI";
pub(super) const MONO: &str = "Cascadia Mono";
pub(super) const HEADER: f32 = 40.;

pub(super) fn surface() -> Div {
    div()
        .size_full()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(rgb(BG))
        .font_family(JP)
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(14.))
        .line_height(px(20.))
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
        .font_weight(FontWeight::MEDIUM)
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

pub(super) fn button(id: impl Into<gpui::ElementId>, label: &'static str) -> Stateful<Div> {
    button_base(id, label).hover(|s| s.bg(rgb(HOVER)))
}

pub(super) fn button_base(id: impl Into<gpui::ElementId>, label: &'static str) -> Stateful<Div> {
    centered()
        .id(id)
        .role(gpui::Role::Button)
        .aria_label(label)
        .cursor_pointer()
        .rounded(px(4.))
        .text_color(rgb(TEXT))
        .active(|s| s.bg(rgb(INSET)))
}

pub(super) fn tool(
    id: &'static str,
    label: &'static str,
    glyph: Icon,
    active: bool,
) -> Stateful<Div> {
    button(id, label)
        .size(px(32.))
        .when(active, |s| s.bg(rgb(SELECTED)))
        .child(glyph.draw(19., if active { ACCENT } else { SUBTLE }))
        .tooltip(tooltip(label))
}

pub(super) fn primary() -> Background {
    tint(0xffbb70, 0xff9f43)
}

pub(super) fn wordmark(px_size: f32) -> Div {
    row()
        .gap(px(px_size * 0.18))
        .child(Icon::Mark.draw(px_size, ACCENT))
        .child(
            div()
                .font_family(LATIN)
                .text_size(px(px_size))
                .line_height(px(px_size * 1.26))
                .font_weight(FontWeight::EXTRA_BOLD)
                .pb(px(px_size * 0.11))
                .child("vcat"),
        )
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
                .w(px(43.))
                .h_full()
                .hover(move |s| s.bg(rgb(if area == Close { 0xc13b34 } else { HOVER })))
                .child(icon.draw(13., TEXT)),
        );
    }
    controls
}

struct Tip(&'static str);

pub(super) fn tooltip(text: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |_, cx| cx.new(|_| Tip(text)).into()
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        row()
            .bg(rgb(0x101114))
            .border_1()
            .border_color(rgb(0x52565e))
            .rounded(px(4.))
            .font_family(JP)
            .text_size(px(13.))
            .line_height(px(19.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(TEXT))
            .px(px(10.))
            .py(px(5.))
            .child(self.0)
    }
}
