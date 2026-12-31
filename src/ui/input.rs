//! Capture and playback use the same spelling for keys, buttons and wheels.
use super::{Source, View, dock::Field, pick};
use gpui::{
    Context, KeyDownEvent, KeyUpEvent, Modifiers, MouseButton, MouseDownEvent, NavigationDirection,
    ScrollEvent, Window, px,
};
use std::time::{Duration, Instant};
use vcat_controls::{Command, Config, Device, Dock, InputAction, Review};

pub(super) enum RewindSource {
    Key(String),
    Button,
}

pub(super) fn chord(key: &str, modifiers: Modifiers) -> String {
    let mut text = String::new();
    for (down, prefix) in [
        (
            modifiers.control || (cfg!(target_os = "macos") && modifiers.platform),
            "ctrl+",
        ),
        (modifiers.alt, "alt+"),
        (modifiers.shift, "shift+"),
        (cfg!(windows) && modifiers.platform, "win+"),
    ] {
        if down {
            text.push_str(prefix)
        }
    }
    text.push_str(match key {
        "escape" => "esc",
        "comma" => ",",
        "period" => ".",
        " " => "space",
        _ => key,
    });
    text
}

pub(super) fn mouse(event: &MouseDownEvent) -> String {
    chord(
        match event.button {
            MouseButton::Left => "left",
            MouseButton::Right => "right",
            MouseButton::Middle => "middle",
            MouseButton::Navigate(NavigationDirection::Back) => "back",
            MouseButton::Navigate(NavigationDirection::Forward) => "forward",
        },
        event.modifiers,
    )
}

pub(super) fn wheel(event: &ScrollEvent) -> Option<String> {
    let dy = event.delta.pixel_delta(px(1.)).y;
    (dy != px(0.)).then(|| {
        chord(
            if dy > px(0.) {
                "wheel-up"
            } else {
                "wheel-down"
            },
            event.modifiers,
        )
    })
}

pub(super) fn display(device: Device, mut key: &str) -> String {
    let mut label = String::new();
    while let Some((modifier, rest)) = key.split_once('+') {
        label.push_str(match modifier {
            "ctrl" if cfg!(target_os = "macos") => "⌘",
            "alt" if cfg!(target_os = "macos") => "⌥",
            "shift" if cfg!(target_os = "macos") => "⇧",
            "ctrl" => "Ctrl+",
            "shift" => "Shift+",
            "alt" => "Alt+",
            "win" => "Win+",
            _ => break,
        });
        key = rest;
    }
    let name = match (device, key) {
        (Device::Mouse, "left") => "左クリック",
        (Device::Mouse, "right") => "右クリック",
        (Device::Mouse, "middle") => "中央クリック",
        (Device::Mouse, "back") => "戻るボタン",
        (Device::Mouse, "forward") => "進むボタン",
        (Device::Mouse, "wheel-up") => "ホイール上",
        (Device::Mouse, "wheel-down") => "ホイール下",
        (_, "left") => "←",
        (_, "right") => "→",
        (_, "down") => "↓",
        (_, "up") => "↑",
        (_, "space") => "Space",
        (_, "esc") => "Esc",
        (_, "pageup") => "PageUp",
        (_, "pagedown") => "PageDown",
        (_, _) => {
            let mut key = key.to_owned();
            if let Some(first) = key.get_mut(0..1) {
                first.make_ascii_uppercase()
            }
            return label + &key;
        }
    };
    label + name
}

fn shortcut(cfg: &Config, device: Device, action: &InputAction) -> Option<String> {
    cfg.inputs(device)
        .filter(|(_, binding)| &binding.action == action)
        .min_by_key(|(key, _)| (key.contains('+'), matches!(*key, "." | ",")))
        .map(|(key, _)| display(device, key))
}

impl View {
    pub(super) fn key_hint(&self, label: &str, action: impl Into<InputAction>) -> String {
        let action = action.into();
        match shortcut(self.cfg(), Device::Keyboard, &action) {
            Some(key) => format!("{label}  {key}"),
            None => label.to_owned(),
        }
    }

    pub(super) fn shortcut(
        &self,
        device: Device,
        action: impl Into<InputAction>,
    ) -> Option<String> {
        shortcut(self.cfg(), device, &action.into())
    }

    pub(super) fn begin_rewind(&mut self, source: RewindSource) {
        self.end_rewind();
        self.rewind = Some(source);
        self.player.rewind(true);
    }

    pub(super) fn release_back_button(&mut self) {
        if matches!(self.rewind, Some(RewindSource::Button)) {
            self.end_rewind();
        }
    }

    pub(super) fn end_rewind(&mut self) {
        if self.rewind.take().is_some() {
            self.player.rewind(false);
        }
    }

    pub(super) fn key_up(&mut self, event: &KeyUpEvent, _: &mut Window, _: &mut Context<Self>) {
        if matches!(&self.rewind, Some(RewindSource::Key(key)) if *key == event.keystroke.key) {
            self.end_rewind();
        }
    }

    pub(super) fn key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !event.is_held {
            self.end_rewind();
        } else if matches!(&self.rewind, Some(RewindSource::Key(key)) if *key == event.keystroke.key)
        {
            return;
        }
        let key = chord(&event.keystroke.key, event.keystroke.modifiers);
        self.last_motion = Instant::now();
        // Escape always provides a way back from transient UI. Its normal
        // binding (including "quit") applies only in a plain player window.
        if key == "esc"
            && (self.page.is_some() || self.state.dock != Dock::Off || window.is_fullscreen())
        {
            if !event.is_held {
                if self.page.is_some() {
                    self.show_settings(None, cx);
                } else if self.state.dock != Dock::Off {
                    self.review(Review::Panel(Dock::Off));
                } else {
                    window.toggle_fullscreen();
                }
            }
            return;
        }
        if let Some(binding) = self.cfg().input(Device::Keyboard, &key) {
            if matches!(binding.action, InputAction::Command(Command::Step(-1))) {
                if !event.is_held {
                    self.begin_rewind(RewindSource::Key(event.keystroke.key.clone()));
                }
            } else {
                self.perform(binding.action.clone(), event.is_held, window, cx);
            }
        }
    }

    pub(super) fn wheel(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(key) = wheel(event)
            && let Some(binding) = self.cfg().input(Device::Mouse, &key)
        {
            self.perform(binding.action.clone(), false, window, cx);
        }
    }

    pub(super) fn mouse_button(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus.focus(window, cx);
        let key = mouse(event);
        let Some(binding) = self.cfg().input(Device::Mouse, &key) else {
            return;
        };
        match binding.action {
            InputAction::Split
                if self.state.review.reference.is_some() && !self.state.native_hdr_active =>
            {
                self.place_split(event.position.x.into(), window);
            }
            InputAction::Pan if self.state.review.zoom > 100 => {
                self.drag_pan = Some((
                    event.position.x.into(),
                    event.position.y.into(),
                    self.state.review.x,
                    self.state.review.y,
                ));
            }
            // As before, modified clicks without a draggable reference or
            // zoomed image behave like ordinary clicks.
            InputAction::Split | InputAction::Pan => {
                if let Some(plain) = self.cfg().input(Device::Mouse, "left") {
                    self.perform(plain.action.clone(), false, window, cx);
                }
            }
            _ => self.perform(binding.action.clone(), false, window, cx),
        }
    }

    fn perform(
        &mut self,
        action: InputAction,
        held: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            InputAction::Command(Command::Step(n)) => {
                let rate = if n < 0 {
                    self.cfg().backstep_rate
                } else {
                    self.cfg().step_rate
                };
                if held
                    && self.last_step.is_some_and(|last| {
                        last.elapsed() < Duration::from_secs_f64(1. / rate.max(1) as f64)
                    })
                {
                    return;
                }
                self.last_step = Some(Instant::now());
                self.player.step(n, held);
            }
            InputAction::Command(cmd @ (Command::VolumeUp | Command::VolumeDown)) => {
                self.player.command(cmd)
            }
            _ if held => (),
            InputAction::OpenFile => pick(cx.entity(), Source::File, cx),
            InputAction::OpenFolder => pick(cx.entity(), Source::Folder, cx),
            InputAction::Fullscreen => window.toggle_fullscreen(),
            InputAction::Settings => self.show_settings(self.page.is_none().then_some(0), cx),
            InputAction::Playlist => self.toggle_dock(Dock::List),
            InputAction::Review => self.toggle_dock(Dock::Review),
            InputAction::Search | InputAction::GoToFrame => {
                let (mode, field) = if action == InputAction::GoToFrame {
                    (Dock::Review, Field::Frame)
                } else {
                    (Dock::List, Field::Search)
                };
                self.focus_field = Some(field);
                self.review(Review::Panel(mode));
                cx.notify();
            }
            InputAction::Command(Command::Settings(page)) => self.show_settings(page, cx),
            InputAction::Command(Command::Quit) => {
                if !self.player.request_quit() {
                    cx.quit()
                }
            }
            InputAction::Command(cmd) => self.player.command(cmd),
            InputAction::Split | InputAction::Pan => (),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_and_dispatch_use_the_same_chords() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let both = Modifiers {
            shift: true,
            ..ctrl
        };
        assert_eq!(chord("escape", Modifiers::default()), "esc");
        assert_eq!(chord("comma", ctrl), "ctrl+,");
        assert_eq!(chord("o", both), "ctrl+shift+o");
        if cfg!(target_os = "macos") {
            let cmd = Modifiers {
                platform: true,
                ..Modifiers::default()
            };
            assert_eq!(chord("comma", cmd), "ctrl+,");
            assert_eq!(chord("o", cmd), "ctrl+o");
            assert_eq!(display(Device::Keyboard, &chord("+", cmd)), "⌘+");
            assert_eq!(display(Device::Keyboard, "shift+right"), "⇧→");
        } else {
            assert_eq!(display(Device::Keyboard, &chord("+", ctrl)), "Ctrl++");
            assert_eq!(display(Device::Keyboard, "shift+right"), "Shift+→");
            assert_eq!(display(Device::Mouse, "shift+right"), "Shift+右クリック");
        }
        let mut cfg = Config::default();
        assert_eq!(
            shortcut(&cfg, Device::Keyboard, &Command::Step(-1).into()).as_deref(),
            Some("←")
        );
        cfg.bind(Device::Keyboard, "left", "").unwrap();
        assert_eq!(
            shortcut(&cfg, Device::Keyboard, &Command::Step(-1).into()).as_deref(),
            Some(",")
        );
        cfg.bind(Device::Keyboard, ",", "").unwrap();
        assert_eq!(
            shortcut(&cfg, Device::Keyboard, &Command::Step(-1).into()),
            None
        );
    }
}
