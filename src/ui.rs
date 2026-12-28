mod chrome;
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
use vcat_controls::{Command, Config};

const RULER: f32 = 38.;
const TRANSPORT: f32 = 76.;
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
    volume_drag: Option<u8>,
    fader: Rc<Cell<(f32, f32)>>,
    title: String,
    preferences: Option<WindowHandle<settings::Settings>>,
    opening: bool,
    page: Option<usize>,
    display: Option<DisplayId>,
    fullscreen: bool,
    last_motion: Instant,
    hidden: bool,
    over_controls: bool,
}

#[derive(Clone, Copy)]
enum Source {
    File,
    Folder,
    Subtitle,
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
                v.player.command(if matches!(source, Source::Subtitle) {
                    Command::SubtitleAdd(path)
                } else {
                    Command::Open(path)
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
        let player = Handle::start(raw.hwnd.get(), config.clone(), initial);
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
            volume_drag: None,
            fader: Rc::default(),
            title: String::new(),
            preferences: None,
            opening: false,
            page: None,
            display: None,
            fullscreen: false,
            last_motion: Instant::now(),
            hidden: false,
            over_controls: false,
        }
    }

    fn cfg(&self) -> &Config {
        self.state.settings.as_deref().unwrap_or(&self.config)
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let state = self.player.snapshot();
        if state.quit {
            cx.quit();
            return;
        }
        if state.panel_request != self.state.panel_request {
            self.show_settings(state.panel_request.1, cx);
        }
        if state.file != self.state.file {
            self.scrub = None;
            self.probe = None;
        }
        let hide = self.fullscreen
            && state.playing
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

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.last_motion = Instant::now();
        let size = window.viewport_size();
        let (x, y): (f32, f32) = (event.position.x.into(), event.position.y.into());
        let w = f32::from(size.width);
        let top = f32::from(size.height) - transport::height(w) - RULER;
        self.over_controls = y >= top;
        let old = (self.probe, self.scrub, self.volume_drag, self.hidden);
        self.hidden = false;
        if !event.dragging() {
            self.scrub = None;
            self.volume_drag = None;
        }
        if self.volume_drag.is_some() {
            self.drag_volume(x);
        }
        let position = || ruler::time_at(x, w, self.state.duration);
        if self.scrub.is_some() {
            self.scrub = Some(position());
        }
        self.probe = (self.volume_drag.is_none()
            && self.state.duration > 0
            && (top..top + RULER).contains(&y))
        .then(position);
        if old != (self.probe, self.scrub, self.volume_drag, self.hidden) {
            cx.notify();
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.scrub.take().is_some() {
            self.player.command(Command::Seek(ruler::time_at(
                event.position.x.into(),
                window.viewport_size().width.into(),
                self.state.duration,
            )));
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
        self.display = window.display(cx).map(|d| d.id());
        if self.fullscreen != window.is_fullscreen() {
            self.fullscreen = window.is_fullscreen();
            self.hidden = false;
            self.last_motion = Instant::now();
            self.over_controls = false;
        }
        let top = if self.fullscreen { 0. } else { HEADER };
        let dock = if self.hidden {
            0.
        } else {
            RULER + transport::height(w)
        };
        let content = (height - top - dock).max(0.);
        let font = f32::from(self.cfg().subtitle_size)
            .min(w / 12.)
            .min(content / 6.)
            .max(12.);
        let caption = if self.state.subtitle > 0 {
            font * 2.7 + 10.
        } else {
            0.
        };
        let video = (content - caption).max(0.);
        let loaded = self.state.size.0 != 0;
        // Snap both edges independently, exactly like GPUI. The D3D child is
        // a sibling of the title bar, subtitles and transport, never an overlay.
        let rect = if loaded {
            video_rect(top, w, video, scale)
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
            window.set_window_title(&format!("{name}   ·   vcat"));
            self.title = name.into();
        }
        surface()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_scroll(cx.listener(|view, event: &ScrollEvent, _, _| {
                let dy = event.delta.pixel_delta(px(1.)).y;
                if dy != px(0.) {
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
                    v.scrub = None;
                    v.probe = None;
                    cx.notify();
                }),
            )
            .on_drop(cx.listener(Self::drop_files))
            .when(!self.fullscreen, |s| s.child(self.titlebar(w, window, cx)))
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
                            cx.listener(|v, _, _, _| v.player.command(Command::Toggle)),
                        )
                    })
                    .when(!loaded, |s| s.child(self.welcome(w, video, cx))),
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
            })
            .when(!self.hidden, |s| {
                s.child(self.timeline(w, cx)).child(self.transport(w, cx))
            })
    }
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
            let chrome = HEADER + RULER + TRANSPORT;
            let width = cx.primary_display().map_or(1120., |display| {
                let screen = display.visible_bounds().size;
                (f32::from(screen.width) - 56.)
                    .min((f32::from(screen.height) - chrome - 52.) * 16. / 9.)
                    .clamp(540., 1120.)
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
