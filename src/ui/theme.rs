use super::icons::Icon;
use gpui::{
    AnyView, App, Background, Bounds, Context, Div, FontWeight, Pixels, Point, Render,
    ScrollHandle, Size, Stateful, Window, WindowControlArea, bounds, canvas, div, fill,
    linear_color_stop, linear_gradient, point, prelude::*, px, rgb, size,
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

struct Tip {
    text: gpui::SharedString,
    cursor: Point<Pixels>,
}

pub(super) fn tooltip(
    text: impl Into<gpui::SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView {
    let text = text.into();
    move |window, cx| {
        cx.new(|_| Tip {
            text: text.clone(),
            cursor: window.mouse_position(),
        })
        .into()
    }
}

// D3D's child HWND and the Metal view sit above GPUI, including its tooltip
// layer. Keep the hint in the same uncovered strip as the hovered control.
fn tip_region(
    viewport: Size<Pixels>,
    cursor: Point<Pixels>,
    video: (i32, u32, u32),
    scale: f32,
) -> Bounds<Pixels> {
    let mut region = bounds(Point::default(), viewport);
    let (y, width, height) = video;
    if width > 0 && height > 0 {
        let top = px(y as f32 / scale);
        let right = px(width as f32 / scale);
        let bottom = px((y as f32 + height as f32) / scale);
        if cursor.y < top {
            region.size.height = top.floor();
        } else if cursor.y < bottom && right.ceil() < viewport.width.floor() {
            region.origin.x = right.ceil();
            region.size.width -= region.origin.x;
        } else {
            region.origin.y = bottom.ceil();
            region.size.height -= region.origin.y;
        }
    }
    region.inset(px(2.))
}

fn tip_position(
    region: Bounds<Pixels>,
    cursor: Point<Pixels>,
    extent: Size<Pixels>,
) -> Point<Pixels> {
    let x = if cursor.x + px(15.) + extent.width <= region.right() {
        cursor.x + px(15.)
    } else {
        cursor.x - px(15.) - extent.width
    };
    let y = if region.size.height < px(40.) {
        region.top() + (region.size.height - extent.height) / 2.
    } else if cursor.y + px(18.) + extent.height <= region.bottom() {
        cursor.y + px(18.)
    } else {
        cursor.y - px(8.) - extent.height
    };
    point(
        x.clamp(
            region.left(),
            (region.right() - extent.width).max(region.left()),
        ),
        y.clamp(
            region.top(),
            (region.bottom() - extent.height).max(region.top()),
        ),
    )
}

impl Render for Tip {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let video = window
            .root::<super::View>()
            .flatten()
            .map(|view| view.read(cx).rect)
            .unwrap_or_default();
        let region = tip_region(
            window.viewport_size(),
            self.cursor,
            video,
            window.scale_factor(),
        );
        let line = px(17.);
        let max_lines = (f32::from(region.size.height - px(8.)) / f32::from(line))
            .floor()
            .max(1.) as usize;
        let width = if max_lines == 1 {
            region.size.width
        } else {
            region.size.width.min(px(460.))
        }
        .max(px(21.));
        // Measure in the same font as the label. A byte or character count is
        // particularly unreliable for mixed Japanese, filenames and shortcuts.
        let run = gpui::TextRun {
            len: self.text.len(),
            font: gpui::font(JP),
            ..Default::default()
        };
        let mut extent = size(px(0.), px(0.));
        if let Ok(lines) = window.text_system().shape_text(
            self.text.clone(),
            px(13.),
            &[run],
            Some(width - px(20.)),
            None,
        ) {
            for wrapped in lines {
                let measured = wrapped.size(line);
                extent.width = extent.width.max(measured.width.ceil());
                extent.height += measured.height;
            }
        }
        let truncate = extent.height > line * max_lines as f32;
        extent.width = (extent.width + px(20.)).min(width);
        extent.height = extent.height.min(line * max_lines as f32) + px(8.);
        gpui::anchored()
            .position(tip_position(region, self.cursor, extent))
            .snap_to_window()
            .child(
                div()
                    .w(extent.width)
                    .bg(rgb(0x101114))
                    .border_1()
                    .border_color(rgb(0x52565e))
                    .rounded(px(2.))
                    .font_family(JP)
                    .text_size(px(13.))
                    .line_height(line)
                    .font_weight(FontWeight::NORMAL)
                    .text_color(rgb(TEXT))
                    .px(px(8.))
                    .py(px(3.))
                    .whitespace_normal()
                    .when(truncate, |s| s.line_clamp(max_lines).text_ellipsis())
                    .child(self.text.clone()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_video_does_not_cover_title_dock_or_transport_hints() {
        let viewport = size(px(600.), px(320.));
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let video = super::super::video_rect(HEADER, 348., 252., scale);
            let top = video.0 as f32 / scale;
            let right = video.1 as f32 / scale;
            let bottom = (video.0 as f32 + video.2 as f32) / scale;
            for (x, y, width, height) in [
                (389., 15., 268., 26.),
                (32., 302., 290., 26.),
                (592., 304., 153., 26.),
                (356., 137., 236., 62.),
                (597., 272., 228., 44.),
            ] {
                let cursor = point(px(x), px(y));
                let region = tip_region(viewport, cursor, video, scale);
                let extent = size(px(width), px(height));
                let position = tip_position(region, cursor, extent);
                let tip = bounds(position, extent);
                assert!(tip.left() >= px(0.) && tip.right() <= viewport.width);
                assert!(tip.top() >= px(0.) && tip.bottom() <= viewport.height);
                assert!(
                    tip.bottom() <= px(top) || tip.left() >= px(right) || tip.top() >= px(bottom),
                    "native surface covered the tip: {tip:?} at {scale}x"
                );
            }
        }
    }

    #[test]
    fn a_fractional_pixel_at_a_video_boundary_is_not_a_dock() {
        let viewport = size(px(541.), px(303.));
        let video = super::super::video_rect(HEADER, 541., 235., 1.25);
        let cursor = point(px(540.), px(264.75));
        let region = tip_region(viewport, cursor, video, 1.25);
        assert!(region.size.width >= px(500.));
        assert!(region.size.height >= px(25.));
    }

    #[test]
    fn inspector_tips_allow_multiple_lines_and_stay_inside_the_smallest_window() {
        let viewport = size(px(394.), px(282.));
        for x in [1., 197., 393.] {
            for y in [1., 141., 281.] {
                let cursor = point(px(x), px(y));
                let region = tip_region(viewport, cursor, (0, 0, 0), 1.);
                let extent = size(px(380.), px(80.));
                let tip = bounds(tip_position(region, cursor, extent), extent);
                assert!(region.size.width >= px(380.));
                assert!(tip.left() >= px(0.) && tip.right() <= viewport.width);
                assert!(tip.top() >= px(0.) && tip.bottom() <= viewport.height);
                assert!(!tip.contains(&cursor));
            }
        }
    }
}
