//! Small, monochrome vector assets. GPUI caches the masks by name and scale.
use gpui::{AssetSource, SharedString, Styled, Svg, px, rgb, svg};
use std::borrow::Cow;

pub(super) struct Icons;

macro_rules! line {
    ($d:literal) => {
        concat!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="none" stroke="black" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round" d=""#, $d, r#""/></svg>"#)
    };
}

macro_rules! solid {
    ($d:literal) => {
        concat!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path d=""#, $d, r#""/></svg>"#)
    };
}

macro_rules! icons {
    ($($name:ident: $svg:expr),+ $(,)?) => {
        #[derive(Clone, Copy)]
        pub(super) enum Icon { $($name),+ }

        impl Icon {
            pub(super) fn draw(self, size: f32, color: u32) -> Svg {
                let name = match self { $(Self::$name => stringify!($name)),+ };
                svg().path(name).size(px(size)).flex_none().text_color(rgb(color))
            }
        }

        impl AssetSource for Icons {
            fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
                let svg = match path {
                    $(stringify!($name) => $svg,)+
                    _ => return Ok(None),
                };
                Ok(Some(Cow::Borrowed(svg.as_bytes())))
            }
            fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
                Ok([$(stringify!($name)),+].into_iter()
                    .filter(|name| name.starts_with(path)).map(Into::into).collect())
            }
        }
    };
}

icons! {
    SidePanel: line!("M3 4h18v16H3z M15 4v16"),
    Mark: r#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32" viewBox="0 0 32 32"><path d="M7 4 Q7.35 1.9 9.3 3 L13.9 5.5 L9.9 26.5 L4.2 29.4 Q2.25 30.35 2.7 28 Z M16.8 7 L22 9.85 L19.95 21.25 L13.15 24.85 Z M24.8 11.36 L30.35 14.4 Q32.3 15.55 30.25 16.7 L23.2 20.3 Z"/></svg>"#,
    File: line!("M5 3h9l5 5v13H5z M14 3v5h5 M10 11l5 3-5 3z"),
    Folder: line!("M3 8V5a1 1 0 0 1 1-1h6l2 2h7a1 1 0 0 1 1 1v2 M2 9h20l-1.8 10a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1z"),
    Video: line!("M4 4h16a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1z M9 21h6 M12 17v4"),
    Audio: line!("M3 10v4 M7.5 6v12 M12 3v18 M16.5 7v10 M21 10v4"),
    Keys: line!("M2 5h20v14H2z M6 9h.2 M10 9h.2 M14 9h.2 M18 9h.2 M6 12h.2 M10 12h.2 M14 12h.2 M18 12h.2 M8 15.4h8"),
    Subtitle: line!("M4 4.5h16a1.5 1.5 0 0 1 1.5 1.5v12a1.5 1.5 0 0 1-1.5 1.5H4A1.5 1.5 0 0 1 2.5 18V6A1.5 1.5 0 0 1 4 4.5z M6.5 12h3 M13 12h4.5 M6.5 15.4h6 M16 15.4h1.5"),
    Sliders: line!("M3 6h3 M10 6h11 M3 12h11 M18 12h3 M3 18h5 M12 18h9 M6 6a2 2 0 1 0 4 0 2 2 0 1 0-4 0 M14 12a2 2 0 1 0 4 0 2 2 0 1 0-4 0 M8 18a2 2 0 1 0 4 0 2 2 0 1 0-4 0"),
    Speaker: line!("M3 9h4l5-4v14l-5-4H3z M15.5 8.5q3.5 3.5 0 7 M18.3 5.7q6.4 6.3 0 12.6"),
    Mute: line!("M3 9h4l5-4v14l-5-4H3z M16 9.5l5 5 M16 14.5l5-5"),
    Expand: line!("M4 10V4h6 M14 4h6v6 M20 14v6h-6 M10 20H4v-6"),
    Contract: line!("M4 9h5V4 M15 4v5h5 M20 15h-5v5 M9 20v-5H4"),
    Play: solid!("M6 4.4q0-2 1.8-.95l12.3 7.4q1.85 1.15 0 2.3l-12.3 7.4Q6 21.6 6 19.6z"),
    Pause: solid!("M5 4h5v16H5z M14 4h5v16h-5z"),
    Previous: solid!("M2 5h2v14H2z M13 5.5V12l8.5-6.5v13L13 12v6.5L4.5 12z"),
    Next: solid!("M22 5h-2v14h2z M11 5.5V12L2.5 5.5v13L11 12v6.5l8.5-6.5z"),
    StepBack: line!("M5 5v14 M18.5 5.5v13L9 12z"),
    StepForward: line!("M19 5v14 M5.5 5.5v13L15 12z"),
    Loop: line!("M3 11V9a3 3 0 0 1 3-3h14l-3-3 M20 6l-3 3 M21 13v2a3 3 0 0 1-3 3H4l3 3 M4 18l3-3"),
    LoopOne: line!("M3 11V9a3 3 0 0 1 3-3h14l-3-3 M20 6l-3 3 M21 13v2a3 3 0 0 1-3 3H4l3 3 M4 18l3-3 M10.5 11l2-1.2V15"),
    Check: line!("M4 12l5 5L20 6"),
    Camera: line!("M3 7h4l2-3h6l2 3h4a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1H3a1 1 0 0 1-1-1V8a1 1 0 0 1 1-1 M16 13a4 4 0 1 1-8 0 4 4 0 1 1 8 0"),
    Review: line!("M6 4h12v17l-6-4-6 4z M9 8h6"),
    Queue: line!("M3 5h2 M9 5h12 M3 11h2 M9 11h12 M3 17h2 M9 17h5 M17 15l5 3-5 3z"),
    Up: line!("M6 14l6-6 6 6"),
    Down: line!("M6 10l6 6 6-6"),
    Right: line!("M10 6l6 6-6 6"),
    Copy: line!("M8 8h12v13H8z M4 16V4h11"),
    Save: line!("M4 4h13l3 3v13H4z M8 4v6h8V4 M8 20v-6h8v6"),
    Plus: line!("M5 12h14 M12 5v14"),
    Minus: line!("M5 12h14"),
    Close: solid!("M3 4.6L4.6 3 12 10.4 19.4 3 21 4.6 13.6 12 21 19.4 19.4 21 12 13.6 4.6 21 3 19.4 10.4 12z"),
    Minimize: solid!("M2 11h20v2H2z"),
    Maximize: solid!("M2 2h20v20H2z M4 4v16h16V4z"),
    Restore: line!("M3.5 8.5h12v12h-12z M8.5 8v-4.5h12v12H16"),
    Head: solid!("M2 1h20v12l-10 10L2 13z"),
}
