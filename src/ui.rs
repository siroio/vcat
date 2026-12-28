mod settings;
use crate::player::{Handle, Snapshot};
use gpui::{
    App, Bounds, Context, ExternalPaths, FocusHandle, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, PathPromptOptions, ScrollEvent, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use vcat_controls::{Command, Config};

const BAR: f32 = 86.;
const ACCENT: u32 = 0x89e5cf;
const MUTED: u32 = 0x9da8ba;

struct View {
    player: Handle,
    state: Snapshot,
    config: Config,
    focus: FocusHandle,
    rect: (u32, u32),
    last_step: Option<Instant>,
    scrub: Option<i64>,
    title: String,
    panel: bool,
    page: usize,
}

fn clock(us: i64) -> String {
    let s = us.max(0) / 1_000_000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{:02}:{:02}", s / 60, s % 60)
    }
}

fn pick(cx: &mut Context<View>, folder: bool, subtitle: bool) {
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: !folder,
        directories: folder,
        multiple: false,
        prompt: None,
    });
    cx.spawn(async move |this, cx| {
        if let Ok(Ok(Some(paths))) = prompt.await
            && let Some(path) = paths.into_iter().next()
        {
            let _ = this.update(cx, |view, _| {
                view.player.command(if subtitle {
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
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
                if this
                    .update(cx, |view, cx| {
                        let state = view.player.snapshot();
                        if state.quit {
                            cx.quit();
                            return;
                        }
                        if state != view.state {
                            if state.panel_request != view.state.panel_request {
                                view.panel = state.panel_request.1.is_some();
                                if let Some(tab) = state.panel_request.1 {
                                    view.page = tab;
                                }
                            }
                            if state.file != view.state.file {
                                view.scrub = None;
                            }
                            view.state = state;
                            cx.notify();
                        }
                    })
                    .is_err()
                {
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
            rect: (0, 0),
            last_step: None,
            scrub: None,
            title: String::new(),
            panel: false,
            page: 0,
        }
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke.key;
        if key == "f2"
            || (matches!(key.as_str(), "," | "comma") && event.keystroke.modifiers.control)
            || (self.panel && matches!(key.as_str(), "esc" | "escape"))
        {
            if !event.is_held {
                self.panel = !self.panel;
                cx.notify();
            }
            return;
        }
        if key == "o" && event.keystroke.modifiers.control && !event.is_held {
            pick(cx, event.keystroke.modifiers.shift, false);
            return;
        }
        if key == "f" && !event.is_held {
            window.toggle_fullscreen();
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
        } else if event.is_held && !matches!(command, Command::VolumeUp | Command::VolumeDown) {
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

    fn transport(
        &self,
        id: &'static str,
        caption: &'static str,
        cmd: Command,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let play = id == "toggle";
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(if play { 44. } else { 35. }))
            .h(px(34.))
            .rounded(px(9.))
            .font_family(if matches!(cmd, Command::Step(_)) {
                "Consolas"
            } else {
                "Segoe MDL2 Assets"
            })
            .text_size(px(if play { 17. } else { 14. }))
            .cursor_pointer()
            .text_color(rgb(if play { 0x0a2523 } else { 0xdde5f1 }))
            .bg(rgb(if play { ACCENT } else { 0x171b23 }))
            .hover(move |s| s.bg(rgb(if play { 0xbef5e7 } else { 0x313947 })))
            .on_click(cx.listener(move |view, _, _, _| view.player.command(cmd.clone())))
            .child(caption)
    }
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let w = f32::from(size.width);
        let content_h = (f32::from(size.height) - BAR).max(0.);
        let scale = window.scale_factor();
        let state = &self.state;
        let cfg = state.settings.as_deref().unwrap_or(&self.config);
        let side = if self.panel {
            if w >= 720. { 326. } else { w }
        } else {
            0.
        };
        let movie_w = w - side;
        let font = f32::from(cfg.subtitle_size)
            .min(movie_w / 12.)
            .min(content_h / 6.)
            .max(12.);
        let sub_h = if state.subtitle > 0 && movie_w > 0. {
            font * 2.6 + 12.
        } else {
            0.
        };
        let h = (content_h - sub_h).max(0.);
        let rect = if state.size.0 == 0 || movie_w == 0. {
            (0, 0)
        } else {
            ((movie_w * scale).round() as u32, (h * scale).round() as u32)
        };
        if self.rect != rect {
            self.player.resize(rect.0, rect.1);
            self.rect = rect;
        }
        let name = Path::new(&state.file)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if name != self.title {
            window.set_window_title(&format!("{name}   ·   vcat"));
            self.title = name.into();
        }
        let position = self.scrub.unwrap_or(state.position);
        let from_x = move |x: f32, duration: i64| {
            let frac = ((x - 20.) / (w - 40.).max(1.)).clamp(0., 1.);
            (f64::from(frac) * duration as f64).round() as i64
        };
        let fraction = if state.duration > 0 {
            (position as f64 / state.duration as f64).clamp(0., 1.) as f32
        } else {
            0.
        };
        let progress = fraction * (w - 40.).max(0.);
        let mut info = if state.file.is_empty() {
            "ローカル動画".to_string()
        } else {
            format!(
                "{}×{}    {}    {}/{}",
                state.size.0,
                state.size.1,
                if state.hardware { "D3D11VA" } else { "CPU" },
                state.index,
                state.count
            )
        };
        if state.hdr == "pq" || state.hdr == "hlg" {
            info = format!("HDR {}   {}", state.hdr.to_uppercase(), info);
        }
        if !state.error.is_empty() {
            info = state.error.clone();
        }
        let time = if w >= 710. && (!state.playing || self.scrub.is_some()) {
            format!(
                "{}.{:03} / {}",
                clock(position),
                position.max(0) / 1000 % 1000,
                clock(state.duration)
            )
        } else {
            format!("{} / {}", clock(position), clock(state.duration))
        };
        let frame = state.frame.map_or("—".into(), |n| format!("#{n}"));
        let open = |id: &'static str, label: &'static str, folder: bool| {
            div()
                .id(id)
                .h(px(32.))
                .px(px(10.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .cursor_pointer()
                .bg(rgb(0x222936))
                .hover(|s| s.bg(rgb(0x343f4d)))
                .text_color(rgb(0xdde5f1))
                .on_click(cx.listener(move |_, _, _, cx| pick(cx, folder, false)))
                .child(label)
        };
        let file_button = open("file", "開く", false);
        let dir_button = open("folder", "フォルダ", true);
        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .on_scroll(cx.listener(move |view, event: &ScrollEvent, _, _| {
                if f32::from(event.position.x) >= movie_w && f32::from(event.position.y) < content_h
                {
                    return;
                }
                let dy = event.delta.pixel_delta(px(1.)).y;
                if dy != px(0.) {
                    view.player.command(if dy > px(0.) {
                        Command::VolumeUp
                    } else {
                        Command::VolumeDown
                    });
                }
            }))
            .on_mouse_move(cx.listener(move |v, event: &MouseMoveEvent, _, cx| {
                if v.scrub.is_some() {
                    v.scrub = event
                        .dragging()
                        .then(|| from_x(event.position.x.into(), v.state.duration));
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |v, event: &MouseUpEvent, _, cx| {
                    if v.scrub.take().is_some() {
                        v.player.command(Command::Seek(from_x(
                            event.position.x.into(),
                            v.state.duration,
                        )));
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|v, _, _, cx| {
                    if v.scrub.take().is_some() {
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(|v, paths: &ExternalPaths, _, _| {
                if let Some(p) = paths.0.first() {
                    let subtitle = p.extension().is_some_and(|ext| {
                        ["srt", "vtt", "webvtt", "ass", "ssa"]
                            .iter()
                            .any(|x| ext.eq_ignore_ascii_case(x))
                    });
                    v.player.command(if subtitle {
                        Command::SubtitleAdd(p.clone())
                    } else {
                        Command::Open(p.clone())
                    })
                }
            }))
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(0x101219))
            .text_color(rgb(0xf1f5f8))
            .text_size(px(13.))
            .font_family("Segoe UI")
            .child(
                div()
                    .w_full()
                    .h(px(content_h))
                    .flex_none()
                    .flex()
                    .child(
                        div()
                            .w(px(movie_w))
                            .h_full()
                            .flex_none()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .h(px(h))
                                    .flex_none()
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(14.))
                                    .overflow_hidden()
                                    .bg(rgb(0x090b10))
                                    .when(state.size.0 != 0, |s| {
                                        s.on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|view, _, _, _| {
                                                view.player.command(Command::Toggle)
                                            }),
                                        )
                                    })
                                    .when(state.size.0 == 0, |s| {
                                        s.child(
                                            div()
                                                .text_size(px(36.))
                                                .font_weight(gpui::FontWeight::BOLD)
                                                .text_color(rgb(ACCENT))
                                                .child("vcat"),
                                        )
                                        .child(
                                            div()
                                                .text_color(rgb(MUTED))
                                                .child("動画またはフォルダをドロップ"),
                                        )
                                        .when(
                                            !state.error.is_empty(),
                                            |s| {
                                                s.child(
                                                    div()
                                                        .text_color(rgb(0xff9e93))
                                                        .child(state.error.clone()),
                                                )
                                            },
                                        )
                                    }),
                            )
                            .when(sub_h > 0., |s| {
                                s.child(
                                    div()
                                        .w_full()
                                        .h(px(sub_h))
                                        .flex_none()
                                        .bg(rgb(0x07090d))
                                        .px(px(10.))
                                        .flex()
                                        .justify_center()
                                        .items_center()
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .max_w_full()
                                                .text_center()
                                                .text_size(px(font))
                                                .line_height(px(font * 1.3))
                                                .font_family("Yu Gothic UI")
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(rgb(0xffffff))
                                                .child(state.caption.clone()),
                                        ),
                                )
                            }),
                    )
                    .when(self.panel, |s| s.child(self.settings_panel(side, cx))),
            )
            .child(
                div()
                    .h(px(BAR))
                    .w_full()
                    .flex_none()
                    .px(px(20.))
                    .bg(rgb(0x171b23))
                    .child(
                        div()
                            .id("timeline")
                            .h(px(26.))
                            .w_full()
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |v, event: &MouseDownEvent, _, cx| {
                                    if v.state.duration > 0 {
                                        v.scrub =
                                            Some(from_x(event.position.x.into(), v.state.duration));
                                        cx.notify();
                                    }
                                }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(4.))
                                    .bg(rgb(0x354051))
                                    .rounded_full()
                                    .child(
                                        div()
                                            .h_full()
                                            .rounded_full()
                                            .w(px(progress))
                                            .bg(rgb(ACCENT)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .h(px(44.))
                            .gap(px(6.))
                            .child(self.transport("prev", "\u{e892}", Command::Prev, cx))
                            .child(self.transport("back", "-1f", Command::Step(-1), cx))
                            .child(self.transport(
                                "toggle",
                                if state.playing {
                                    "\u{e769}"
                                } else {
                                    "\u{e768}"
                                },
                                Command::Toggle,
                                cx,
                            ))
                            .child(self.transport("forward", "+1f", Command::Step(1), cx))
                            .child(self.transport("next", "\u{e893}", Command::Next, cx))
                            .child(div().ml(px(7.)).font_family("Consolas").child(time))
                            .when(w >= 625., |s| {
                                s.child(
                                    div()
                                        .ml(px(6.))
                                        .font_family("Consolas")
                                        .text_color(rgb(ACCENT))
                                        .child(frame),
                                )
                            })
                            .child(
                                div()
                                    .ml(px(10.))
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(rgb(if state.error.is_empty() {
                                        MUTED
                                    } else {
                                        0xff9e93
                                    }))
                                    .child(info),
                            )
                            .when(w >= 790., |s| {
                                s.child(
                                    div()
                                        .id("repeat")
                                        .cursor_pointer()
                                        .px(px(6.))
                                        .font_family("Segoe MDL2 Assets")
                                        .text_size(px(16.))
                                        .text_color(rgb(
                                            if state.repeat == vcat_controls::Repeat::Off {
                                                MUTED
                                            } else {
                                                ACCENT
                                            },
                                        ))
                                        .hover(|s| s.text_color(rgb(ACCENT)))
                                        .child(if state.repeat == vcat_controls::Repeat::One {
                                            "\u{e8ed}"
                                        } else {
                                            "\u{e8ee}"
                                        })
                                        .on_click(cx.listener(|v, _, _, _| {
                                            use vcat_controls::Repeat::*;
                                            v.player.command(Command::Repeat(
                                                match v.state.repeat {
                                                    Off => One,
                                                    One => All,
                                                    All => Off,
                                                },
                                            ));
                                        })),
                                )
                            })
                            .when(w >= 625., |s| {
                                s.child(
                                    div()
                                        .id("sound")
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.))
                                        .px(px(6.))
                                        .hover(|s| s.text_color(rgb(ACCENT)))
                                        .child(
                                            div()
                                                .font_family("Segoe MDL2 Assets")
                                                .text_size(px(15.))
                                                .child(if state.muted || state.volume == 0 {
                                                    "\u{e74f}"
                                                } else {
                                                    "\u{e767}"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .font_family("Consolas")
                                                .text_size(px(12.))
                                                .child(format!("{}%", state.volume)),
                                        )
                                        .on_click(cx.listener(|v, _, _, _| {
                                            v.player.command(Command::Mute)
                                        })),
                                )
                            })
                            .when(w >= 925., |s| {
                                s.child(
                                    div()
                                        .id("speed")
                                        .cursor_pointer()
                                        .px(px(5.))
                                        .text_color(rgb(if cfg.speed == 100 {
                                            MUTED
                                        } else {
                                            ACCENT
                                        }))
                                        .font_family("Consolas")
                                        .child(format!("{:.2}×", f64::from(cfg.speed) / 100.))
                                        .on_click(cx.listener(|v, _, _, cx| {
                                            v.page = 0;
                                            v.panel = true;
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(w >= 575., |s| s.child(file_button))
                            .when(w >= 730., |s| s.child(dir_button))
                            .child(
                                div()
                                    .id("settings")
                                    .cursor_pointer()
                                    .font_family("Segoe MDL2 Assets")
                                    .text_size(px(16.))
                                    .px(px(8.))
                                    .text_color(rgb(if self.panel { ACCENT } else { 0xdde5f1 }))
                                    .hover(|s| s.text_color(rgb(ACCENT)))
                                    .child("\u{e713}")
                                    .on_click(cx.listener(|v, _, _, cx| {
                                        v.panel = !v.panel;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("full")
                                    .cursor_pointer()
                                    .font_family("Segoe MDL2 Assets")
                                    .text_size(px(16.))
                                    .px(px(9.))
                                    .hover(|s| s.text_color(rgb(ACCENT)))
                                    .child("\u{e740}")
                                    .on_click(|_, window, _| window.toggle_fullscreen()),
                            ),
                    ),
            )
    }
}

pub fn run(initial: Option<PathBuf>, config: Config) {
    gpui_platform::application().run(move |cx: &mut App| {
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let bounds = Bounds::centered(None, size(px(1024.), px(576. + BAR)), cx);
        let result = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(540.), px(290.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("vcat".into()),
                    ..Default::default()
                }),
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
