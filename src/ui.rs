mod chrome;
mod dock;
mod entry;
mod icons;
mod ruler;
mod settings;
mod theme;
mod transport;

use crate::player::{Handle, Snapshot};
use gpui::{
    App, Bounds, Context, DisplayId, Entity, ExternalPaths, FocusHandle, FontWeight, KeyDownEvent,
    MouseButton, MouseMoveEvent, MouseUpEvent, PathPromptOptions, ScrollEvent, TitlebarOptions,
    Window, WindowBounds, WindowHandle, WindowOptions, div, prelude::*, px, rgb, size,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};
use theme::*;
use vcat_controls::{Command, Config, Dock, Review};

const REVIEW_RULER: f32 = 34.;
const TRANSPORT: f32 = 38.;
const HIDE_AFTER: Duration = Duration::from_millis(2300);

struct View {
    player: Handle,
    state: Snapshot,
    config: Config,
    focus: FocusHandle,
    rect: (i32, u32, u32),
    last_step: Option<Instant>,
    scrub: Option<i64>,
    probe: Option<i64>,
    hover_clock: Option<(i64, Instant)>,
    requested_preview: Option<i64>,
    notice_until: Option<Instant>,
    volume_drag: Option<u8>,
    fader: Rc<Cell<(f32, f32)>>,
    rail: Rc<Cell<ruler::Rail>>,
    title: String,
    preferences: Option<WindowHandle<settings::Settings>>,
    opening: bool,
    page: Option<usize>,
    display: Option<DisplayId>,
    fullscreen: bool,
    last_motion: Instant,
    hidden: bool,
    over_controls: bool,
    opening_media: bool,
    panel: Option<dock::Panel>,
    drawn_dock: Dock,
    last_dock: Dock,
    show_frames: bool,
    focus_field: Option<dock::Field>,
    drag_pan: Option<(f32, f32, i16, i16)>,
    drag_split: Option<u8>,
}

#[derive(Clone, Copy)]
enum Source {
    File,
    Folder,
    Subtitle,
    Comparison,
}

fn pick(view: Entity<View>, source: Source, cx: &mut App) {
    let folder = matches!(source, Source::Folder);
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: !folder,
        directories: folder,
        multiple: false,
        prompt: None,
    });
    cx.spawn(async move |cx| {
        if let Ok(Ok(Some(paths))) = prompt.await
            && let Some(path) = paths.into_iter().next()
        {
            view.update(cx, |v, _| {
                v.player.command(match source {
                    Source::Subtitle => Command::SubtitleAdd(path),
                    Source::Comparison => Command::Review(Review::CompareFile(path)),
                    _ => Command::Open(path),
                })
            });
        }
    })
    .detach();
}

impl View {
    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        config: Config,
        initial: Option<PathBuf>,
    ) -> Self {
        let RawWindowHandle::Win32(raw) = HasWindowHandle::window_handle(window)
            .expect("GPUI HWND")
            .as_raw()
        else {
            unreachable!("Windows renderer")
        };
        let opening_media = initial.is_some();
        let initial_rect = opening_media.then(|| {
            let size = window.viewport_size();
            let width = f32::from(size.width);
            let height = (f32::from(size.height) - HEADER - TRANSPORT).max(0.);
            video_rect(HEADER, width, height, window.scale_factor())
        });
        let player = Handle::start(raw.hwnd.get(), config.clone(), initial, initial_rect);
        let close = player.on_close();
        window.on_window_should_close(cx, move |_, _| close());
        let main_id = Window::window_handle(window).window_id();
        let this = cx.weak_entity();
        cx.on_window_closed(move |cx, id| {
            if id == main_id {
                cx.quit();
                return;
            }
            // Closing preferences via the CLI or the toolbar can synchronously
            // report the close while the owner is still handling that command.
            let this = this.clone();
            cx.defer(move |cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.preferences.is_some_and(|h| h.window_id() == id) {
                        v.preferences = None;
                        v.page = None;
                        cx.notify();
                    }
                });
            });
        })
        .detach();
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                if this.update(cx, Self::refresh).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            player,
            state: Snapshot::default(),
            config,
            focus,
            rect: (0, 0, 0),
            last_step: None,
            scrub: None,
            probe: None,
            hover_clock: None,
            requested_preview: None,
            notice_until: None,
            volume_drag: None,
            fader: Rc::default(),
            rail: Rc::default(),
            title: String::new(),
            preferences: None,
            opening: false,
            page: None,
            display: None,
            fullscreen: false,
            last_motion: Instant::now(),
            hidden: false,
            over_controls: false,
            opening_media,
            panel: None,
            drawn_dock: Dock::Off,
            last_dock: Dock::List,
            show_frames: false,
            focus_field: None,
            drag_pan: None,
            drag_split: None,
        }
    }

    fn cfg(&self) -> &Config {
        self.state.settings.as_deref().unwrap_or(&self.config)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let state = self.player.snapshot();
        if !state.file.is_empty() || !state.error.is_empty() {
            self.opening_media = false;
        }
        if state.quit {
            cx.quit();
            return;
        }
        if state.panel_request != self.state.panel_request {
            self.show_settings(state.panel_request.1, cx);
        }
        if state.file != self.state.file {
            self.drag_pan = None;
            self.drag_split = None;
            self.scrub = None;
            self.probe = None;
            self.requested_preview = None;
            self.hover_clock = None;
            self.notice_until = None;
        }
        if state.dock != self.state.dock {
            self.scrub = None;
            self.probe = None;
        }
        let hover = self
            .scrub
            .or(self.probe)
            .filter(|_| state.duration > 0 && !state.native_hdr_active);
        if hover != self.hover_clock.map(|s| s.0) {
            self.hover_clock = hover.map(|us| (us, Instant::now()));
            if self.requested_preview.take().is_some() {
                self.player.preview(None);
            }
        }
        if let Some((us, since)) = self.hover_clock
            && self.requested_preview != Some(us)
            && since.elapsed() >= Duration::from_millis(135)
        {
            self.player
                .preview(Some((us, self.rail.get().preview(us, state.duration))));
            self.requested_preview = Some(us);
        }
        if state.notice.0 != self.state.notice.0 {
            self.notice_until = Some(Instant::now() + Duration::from_millis(2300));
        }
        if self.notice_until.is_some_and(|end| end <= Instant::now()) {
            self.notice_until = None;
            cx.notify();
        }
        let hide = self.fullscreen
            && state.playing
            && state.dock == Dock::Off
            && !self.over_controls
            && self.scrub.is_none()
            && self.volume_drag.is_none()
            && self.last_motion.elapsed() > HIDE_AFTER;
        let visibility_changed = self.hidden != hide;
        self.hidden = hide;
        if state != self.state || visibility_changed {
            if state.saved
                && !self.state.saved
                && let Some(config) = state.settings.as_deref()
            {
                self.config = config.clone();
            }
            self.state = state;
            cx.notify();
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let mods = event.keystroke.modifiers;
        let escape = matches!(key, "esc" | "escape");
        self.last_motion = Instant::now();
        if self.page.is_none() && escape && self.state.dock != Dock::Off {
            if !event.is_held {
                self.review(Review::Panel(Dock::Off));
            }
            return;
        }
        if key == "f3" || key == "f4" {
            if !event.is_held {
                self.toggle_dock(if key == "f3" {
                    Dock::List
                } else {
                    Dock::Review
                });
            }
            return;
        }
        if mods.control && matches!(key, "g" | "f") {
            if !event.is_held {
                let (mode, field) = if key == "g" {
                    (Dock::Review, dock::Field::Frame)
                } else {
                    (Dock::List, dock::Field::Search)
                };
                self.focus_field = Some(field);
                self.review(Review::Panel(mode));
                cx.notify();
            }
            return;
        }
        if mods.control && matches!(key, "c" | "+" | "=" | "-" | "0") {
            if !event.is_held {
                self.review(match key {
                    "c" => Review::CopyFrame,
                    "-" => Review::ZoomOut,
                    "0" => Review::Zoom(100),
                    _ => Review::ZoomIn,
                });
            }
            return;
        }
        if key == "f2"
            || (matches!(key, "," | "comma") && mods.control)
            || (self.page.is_some() && escape)
        {
            if !event.is_held {
                self.show_settings(self.page.is_none().then_some(0), cx);
            }
            return;
        }
        if key == "f1" {
            if !event.is_held {
                self.show_settings(Some(settings::KEYS), cx);
            }
            return;
        }
        if key == "o" && mods.control {
            if !event.is_held {
                let src = if mods.shift {
                    Source::Folder
                } else {
                    Source::File
                };
                pick(cx.entity(), src, cx);
            }
            return;
        }
        if key == "f" || (escape && window.is_fullscreen()) {
            if !event.is_held {
                window.toggle_fullscreen();
            }
            return;
        }
        let Some(command) = self.config.binding(key) else {
            return;
        };
        if let Command::Step(n) = command {
            let rate = if n < 0 {
                self.config.backstep_rate
            } else {
                self.config.step_rate
            };
            if event.is_held
                && self.last_step.is_some_and(|last| {
                    last.elapsed() < Duration::from_secs_f64(1. / rate.max(1) as f64)
                })
            {
                return;
            }
            self.last_step = Some(Instant::now());
            self.player.step(n, event.is_held);
            return;
        }
        if event.is_held && !matches!(command, Command::VolumeUp | Command::VolumeDown) {
            return;
        }
        if command == Command::Quit {
            if !self.player.request_quit() {
                cx.quit();
            }
        } else {
            self.player.command(command);
        }
    }

    fn place_split(&mut self, x: f32, window: &Window) {
        let (left, width, _) =
            picture_bounds(self.rect, self.state.display_aspect, window.scale_factor());
        let split = ((x - left) * 100. / width.max(1.)).round().clamp(0., 100.) as u8;
        if self.drag_split != Some(split) {
            self.drag_split = Some(split);
            self.review(Review::Compare(split));
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.last_motion = Instant::now();
        let size = window.viewport_size();
        let (x, y): (f32, f32) = (event.position.x.into(), event.position.y.into());
        let top = f32::from(size.height) - TRANSPORT - self.ruler_height();
        self.over_controls = y >= top;
        let old = (self.probe, self.scrub, self.volume_drag, self.hidden);
        self.hidden = false;
        if !event.dragging() {
            self.scrub = None;
            self.volume_drag = None;
            self.drag_pan = None;
            self.drag_split = None;
        }
        if self.drag_split.is_some() {
            self.place_split(x, window);
            return;
        }
        if let Some((sx, sy, px, py)) = self.drag_pan {
            let scale = (self.state.review.zoom as f32 / 100. - 1.).max(0.25);
            let axis = |value: i16, d: f32, size: f32| {
                (value as f32 - 200. * d / (scale * size.max(1.)))
                    .round()
                    .clamp(-100., 100.) as i16
            };
            let (_, width, height) =
                picture_bounds(self.rect, self.state.display_aspect, window.scale_factor());
            let next = (axis(px, x - sx, width), axis(py, y - sy, height));
            if next != (self.state.review.x, self.state.review.y) {
                self.review(Review::Pan(next.0, next.1))
            }
            return;
        }
        if self.volume_drag.is_some() {
            self.drag_volume(x);
        }
        let rail = self.rail.get();
        let position = || rail.time(x, self.state.duration);
        if self.scrub.is_some() {
            self.scrub = Some(position());
        }
        self.probe = (self.volume_drag.is_none() && self.state.duration > 0 && rail.contains(x, y))
            .then(position);
        if old != (self.probe, self.scrub, self.volume_drag, self.hidden) {
            cx.notify();
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.drag_pan = None;
        if self.drag_split.is_some() {
            self.place_split(event.position.x.into(), window);
            self.drag_split = None;
        }
        if self.scrub.take().is_some() {
            self.player.command(Command::Seek(
                self.rail
                    .get()
                    .time(event.position.x.into(), self.state.duration),
            ));
            cx.notify();
        }
        if self.volume_drag.is_some() {
            self.drag_volume(event.position.x.into());
            self.volume_drag = None;
            cx.notify();
        }
    }

    fn drop_files(&mut self, paths: &ExternalPaths, _: &mut Window, _: &mut Context<Self>) {
        if let Some(p) = paths.0.first() {
            let subtitle = p.extension().is_some_and(|ext| {
                ["srt", "vtt", "webvtt", "ass", "ssa"]
                    .iter()
                    .any(|x| ext.eq_ignore_ascii_case(x))
            });
            self.player.command(if subtitle {
                Command::SubtitleAdd(p.clone())
            } else {
                Command::Open(p.clone())
            });
        }
    }
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let w = f32::from(size.width);
        let height = f32::from(size.height);
        let scale = window.scale_factor();
        if self.drawn_dock != self.state.dock {
            self.drawn_dock = self.state.dock;
            self.focus.focus(window, cx);
            if self.state.dock == Dock::Off {
                self.focus_field = None;
                self.panel = None;
            } else {
                self.last_dock = self.state.dock;
            }
        }
        self.display = window.display(cx).map(|d| d.id());
        if self.fullscreen != window.is_fullscreen() {
            self.fullscreen = window.is_fullscreen();
            self.hidden = false;
            self.last_motion = Instant::now();
            self.over_controls = false;
        }
        let top = if self.fullscreen { 0. } else { HEADER };
        let loaded = self.state.size.0 != 0;
        let dock = if self.hidden || !loaded {
            self.rail.set(ruler::Rail::default());
            0.
        } else {
            self.ruler_height() + TRANSPORT
        };
        let content = (height - top - dock).max(0.);
        let side = self.dock_width(w);
        let stage = w - side;
        let font = f32::from(self.cfg().subtitle_size)
            .min(stage / 12.)
            .min(content / 6.)
            .max(12.);
        let caption = if self.state.subtitle > 0 {
            font * 2.7 + 10.
        } else {
            0.
        };
        let video = (content - caption).max(0.);
        // Snap both edges independently, exactly like GPUI. The D3D child is
        // a sibling of the title bar, subtitles and transport, never an overlay.
        let rect = if loaded {
            video_rect(top, stage, video, scale)
        } else {
            (0, 0, 0)
        };
        if self.rect != rect {
            self.player.resize(rect.0, rect.1, rect.2);
            self.rect = rect;
        }
        let name = Path::new(&self.state.file)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if name != self.title {
            window.set_window_title(&format!("{name} - vcat"));
            self.title = name.into();
        }
        let panel = (side > 0.).then(|| self.dock_panel(side, window, cx));
        surface()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_scroll(cx.listener(|view, event: &ScrollEvent, _, _| {
                let dy = event.delta.pixel_delta(px(1.)).y;
                if event.modifiers.control && dy != px(0.) {
                    view.review(if dy > px(0.) {
                        Review::ZoomIn
                    } else {
                        Review::ZoomOut
                    });
                } else if dy != px(0.) {
                    view.player.command(if dy > px(0.) {
                        Command::VolumeUp
                    } else {
                        Command::VolumeDown
                    });
                }
            }))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|v, _, _, cx| {
                    v.volume_drag = None;
                    v.drag_pan = None;
                    v.drag_split = None;
                    v.scrub = None;
                    v.probe = None;
                    cx.notify();
                }),
            )
            .on_drop(cx.listener(Self::drop_files))
            .when(!self.fullscreen, |s| s.child(self.titlebar(window, cx)))
            .child(
                row()
                    .w_full()
                    .h(px(content))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_none()
                            .w(px(stage))
                            .h_full()
                            .child(
                                div()
                                    .w_full()
                                    .h(px(video))
                                    .flex_none()
                                    .overflow_hidden()
                                    .bg(rgb(0x0d0e11))
                                    .when(loaded, |s| {
                                        s.on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                |v, ev: &gpui::MouseDownEvent, window, cx| {
                                                    v.focus.focus(window, cx);
                                                    if ev.modifiers.shift
                                                        && v.state.review.reference.is_some()
                                                        && !v.state.native_hdr_active
                                                    {
                                                        v.place_split(ev.position.x.into(), window);
                                                    } else if ev.modifiers.control
                                                        && v.state.review.zoom > 100
                                                    {
                                                        v.drag_pan = Some((
                                                            ev.position.x.into(),
                                                            ev.position.y.into(),
                                                            v.state.review.x,
                                                            v.state.review.y,
                                                        ));
                                                    } else {
                                                        v.player.command(Command::Toggle)
                                                    }
                                                },
                                            ),
                                        )
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(|v, _, _, _| v.toggle_dock(Dock::Review)),
                                        )
                                    })
                                    .when(!loaded && !self.opening_media, |s| {
                                        s.child(self.welcome(cx))
                                    }),
                            )
                            .when(caption > 0., |s| {
                                s.child(
                                    centered()
                                        .w_full()
                                        .h(px(caption))
                                        .bg(rgb(0x090a0c))
                                        .px(px(12.))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .max_w_full()
                                                .text_center()
                                                .text_size(px(font))
                                                .line_height(px(font * 1.35))
                                                .font_family(JP)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(0xffffff))
                                                .child(self.state.caption.clone()),
                                        ),
                                )
                            }),
                    )
                    .children(panel),
            )
            .when(loaded && !self.hidden, |s| {
                s.when(self.state.dock == Dock::Review, |s| {
                    s.child(self.timeline(w, cx))
                })
                .child(self.transport(w, cx))
            })
    }
}

// Match the D3D viewport after pixel rounding, then return logical coordinates.
fn picture_bounds(rect: (i32, u32, u32), aspect: f32, scale: f32) -> (f32, f32, f32) {
    let (_, w, h) = rect;
    if w == 0 || h == 0 || aspect <= 0. {
        return (0., 1., 1.);
    }
    let (w, h) = (w as f32, h as f32);
    let width = (h * aspect).round().clamp(1., w);
    let height = (w / aspect).round().clamp(1., h);
    (
        ((w - width) * 0.5).floor() / scale,
        width / scale,
        height / scale,
    )
}

fn video_rect(top: f32, width: f32, height: f32, scale: f32) -> (i32, u32, u32) {
    let y = (top * scale).round();
    (
        y as i32,
        (width * scale).round() as u32,
        (((top + height) * scale).round() - y) as u32,
    )
}

fn title_options(title: &'static str) -> Option<TitlebarOptions> {
    Some(TitlebarOptions {
        title: Some(title.into()),
        appears_transparent: true,
        ..Default::default()
    })
}

pub fn run(initial: Option<PathBuf>, config: Config) {
    gpui_platform::application()
        .with_assets(icons::Icons)
        .run(move |cx: &mut App| {
            let chrome = HEADER + TRANSPORT;
            let preferred = if initial.is_some() { 1120. } else { 800. };
            let width = cx.primary_display().map_or(preferred, |display| {
                let screen = display.visible_bounds().size;
                (f32::from(screen.width) - 56.)
                    .min((f32::from(screen.height) - chrome - 52.) * 16. / 9.)
                    .clamp(540., preferred)
                    .floor()
            });
            let bounds = Bounds::centered(
                None,
                size(px(width), px((width * 9. / 16.).round() + chrome)),
                cx,
            );
            let result = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(540.), px(300.))),
                    titlebar: title_options("vcat"),
                    ..Default::default()
                },
                move |window, cx| cx.new(|cx| View::new(window, cx, config, initial)),
            );
            cx.spawn(async move |cx| {
                cx.update(move |cx| cx.activate(true));
                if let Err(e) = result.await {
                    eprintln!("vcat: {e:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparison_and_pan_exclude_letterboxing() {
        assert_eq!(picture_bounds((40, 1500, 750), 1., 1.5), (250., 500., 500.));
        assert_eq!(picture_bounds((40, 900, 900), 2., 1.5), (0., 600., 300.));
        assert_eq!(picture_bounds((0, 0, 0), 0., 1.), (0., 1., 1.));
    }

    #[test]
    fn d3d_child_does_not_cover_the_title_or_transport_at_fractional_dpi() {
        for scale in [1., 1.25, 1.5, 1.75, 2.] {
            let (top, width, height) = video_rect(HEADER, 1024., 574.5, scale);
            assert_eq!(top, (HEADER * scale).round() as i32);
            assert_eq!(width, (1024. * scale).round() as u32);
            assert_eq!(
                top as u32 + height,
                ((HEADER + 574.5) * scale).round() as u32
            );
            assert_eq!(video_rect(0., 1024., 600., scale).0, 0);
        }
    }
}
