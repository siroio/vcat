//! Commands used in TOML and by the editor. Window actions run on the
//! GPUI thread, player commands follow the same path as local control.
use crate::{Command, Config, parse_command};
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Device {
    #[default]
    Keyboard,
    Mouse,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InputAction {
    Command(Command),
    OpenFile,
    OpenFolder,
    Fullscreen,
    Settings,
    Playlist,
    Review,
    Search,
    GoToFrame,
    Pan,
    Split,
}

impl From<Command> for InputAction {
    fn from(command: Command) -> Self {
        Self::Command(command)
    }
}

impl From<crate::Review> for InputAction {
    fn from(review: crate::Review) -> Self {
        Self::Command(Command::Review(review))
    }
}

#[derive(Clone, Debug)]
pub struct Binding {
    // Retain the spelling of relative paths, numbers and user-supplied arguments.
    pub text: String,
    pub action: InputAction,
}

impl PartialEq for Binding {
    fn eq(&self, other: &Self) -> bool {
        self.action == other.action
    }
}
impl Eq for Binding {}

impl Binding {
    pub fn parse(device: Device, key: &str, text: &str) -> Result<Self, String> {
        use InputAction::*;
        let text = text.trim();
        let action = match text {
            "open-file" => OpenFile,
            "open-folder" => OpenFolder,
            "fullscreen" => Fullscreen,
            "toggle-settings" => Settings,
            "toggle-list" => Playlist,
            "toggle-review" => Review,
            "search" => Search,
            "go-to-frame" => GoToFrame,
            "drag-pan" | "drag-split" => {
                if device != Device::Mouse || !(key == "left" || key.ends_with("+left")) {
                    return Err("ドラッグは左ボタンに割り当ててください".into());
                }
                if text == "drag-pan" { Pan } else { Split }
            }
            _ => {
                // Do not recursively parse a binding inside another binding.
                if matches!(
                    text.split_whitespace().next(),
                    Some("bind" | "mouse-bind" | "unbind" | "mouse-unbind")
                ) {
                    return Err("割り当てを変更するコマンドは登録できません".into());
                }
                Command(parse_command(text)?)
            }
        };
        Ok(Self {
            text: text.into(),
            action,
        })
    }
}

const KEYS: &[(&str, &str)] = &[
    ("space", "toggle"),
    ("up", "volume-up"),
    ("down", "volume-down"),
    ("m", "mute"),
    ("a", "audio-next"),
    ("s", "subtitle-next"),
    ("[", "speed-down"),
    ("]", "speed-up"),
    ("0", "speed 1.0"),
    (",", "frame-step -1"),
    (".", "frame-step 1"),
    ("left", "frame-step -1"),
    ("right", "frame-step 1"),
    ("shift+left", "seek-backward"),
    ("shift+right", "seek-forward"),
    ("n", "next"),
    ("p", "prev"),
    ("i", "loop a"),
    ("o", "loop b"),
    ("u", "loop clear"),
    ("l", "loop toggle"),
    ("k", "mark"),
    ("r", "compare pin"),
    ("c", "compare toggle"),
    ("f8", "snapshot"),
    ("esc", "quit"),
    ("ctrl+o", "open-file"),
    ("ctrl+shift+o", "open-folder"),
    ("f", "fullscreen"),
    ("f2", "toggle-settings"),
    ("ctrl+,", "toggle-settings"),
    ("f1", "settings keys"),
    ("f3", "toggle-list"),
    ("f4", "toggle-review"),
    ("ctrl+f", "search"),
    ("ctrl+g", "go-to-frame"),
    ("ctrl+c", "copy-frame"),
    ("ctrl++", "zoom in"),
    ("ctrl+=", "zoom in"),
    ("ctrl+-", "zoom out"),
    ("ctrl+0", "zoom fit"),
];
const MOUSE: &[(&str, &str)] = &[
    ("left", "toggle"),
    ("right", "toggle-review"),
    ("wheel-up", "volume-up"),
    ("wheel-down", "volume-down"),
    ("ctrl+wheel-up", "zoom in"),
    ("ctrl+wheel-down", "zoom out"),
    ("ctrl+left", "drag-pan"),
    ("shift+left", "drag-split"),
];

type Map = BTreeMap<String, Binding>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bindings([Arc<Map>; 2]);

impl Default for Bindings {
    fn default() -> Self {
        static BUILTINS: LazyLock<Bindings> = LazyLock::new(|| {
            Bindings([Device::Keyboard, Device::Mouse].map(|device| {
                Arc::new(
                    device
                        .defaults()
                        .iter()
                        .map(|&(key, text)| {
                            (
                                key.into(),
                                Binding::parse(device, key, text).expect("built-in binding"),
                            )
                        })
                        .collect(),
                )
            }))
        });
        BUILTINS.clone()
    }
}

impl Device {
    pub(crate) fn section(self) -> &'static str {
        match self {
            Self::Keyboard => "keybinds",
            Self::Mouse => "mouse",
        }
    }

    pub fn defaults(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Keyboard => KEYS,
            Self::Mouse => MOUSE,
        }
    }

    /// GPUI reports '+' as a key. Split only the modifier prefixes so
    /// the key in "Ctrl++" survives normalisation.
    pub fn normalize(self, name: &str) -> Result<String, String> {
        let lower = name.to_ascii_lowercase();
        let mut key = lower.as_str();
        let mut modifiers = [false; 4];
        while key != "+" {
            let Some((prefix, rest)) = key.split_once('+') else {
                break;
            };
            let index = match prefix.trim() {
                #[cfg(target_os = "macos")]
                "cmd" | "command" => 0,
                #[cfg(target_os = "macos")]
                "opt" | "option" => 1,
                "ctrl" | "control" => 0,
                "alt" => 1,
                "shift" => 2,
                "win" | "windows" => 3,
                _ => return Err(format!("不明な修飾キーです: {prefix}")),
            };
            if std::mem::replace(&mut modifiers[index], true) {
                return Err("修飾キーが重複しています".into());
            }
            key = rest;
        }
        let key = match key {
            " " => "space",
            _ => key.trim(),
        };
        let key = match key {
            "comma" => ",",
            "period" => ".",
            "escape" => "esc",
            "plus" => "+",
            "minus" => "-",
            "return" => "enter",
            _ => key,
        };
        let valid = match self {
            Self::Mouse => matches!(
                key,
                "left" | "right" | "middle" | "back" | "forward" | "wheel-up" | "wheel-down"
            ),
            Self::Keyboard => {
                (key.chars().count() == 1 && !key.chars().any(char::is_control))
                    || matches!(
                        key,
                        "space"
                            | "backspace"
                            | "enter"
                            | "tab"
                            | "up"
                            | "down"
                            | "right"
                            | "left"
                            | "home"
                            | "end"
                            | "pageup"
                            | "pagedown"
                            | "back"
                            | "forward"
                            | "esc"
                            | "insert"
                            | "delete"
                            | "menu"
                    )
                    || key.strip_prefix('f').is_some_and(|n| {
                        !n.starts_with(['0', '+']) && matches!(n.parse::<u8>(), Ok(1..=24))
                    })
            }
        };
        if !valid {
            return Err(format!("不明な入力です: {name}"));
        }
        let mut result = String::with_capacity(name.len());
        for (on, prefix) in modifiers
            .into_iter()
            .zip(["ctrl+", "alt+", "shift+", "win+"])
        {
            if on {
                result.push_str(prefix)
            }
        }
        result.push_str(key);
        Ok(result)
    }

    pub(crate) fn config_name(self, raw: &str) -> Result<String, String> {
        // Older versions accepted arbitrary GPUI key names. Preserve unknown
        // names in user TOML even if this platform cannot capture them.
        match self {
            Self::Keyboard => Ok(self
                .normalize(raw)
                .unwrap_or_else(|_| raw.to_ascii_lowercase())),
            Self::Mouse => self.normalize(raw),
        }
    }
}

impl Config {
    pub fn binding(&self, key: &str) -> Option<Command> {
        match &self.input(Device::Keyboard, key)?.action {
            InputAction::Command(cmd) => Some(cmd.clone()),
            _ => None,
        }
    }

    /// Active player commands, excluding actions handled by the window.
    pub fn bindings(&self) -> impl Iterator<Item = (&str, &Command)> {
        self.inputs(Device::Keyboard)
            .filter_map(|(key, binding)| match &binding.action {
                InputAction::Command(cmd) => Some((key, cmd)),
                _ => None,
            })
    }

    pub fn input(&self, device: Device, key: &str) -> Option<&Binding> {
        let map = &self.bindings.0[device as usize];
        map.get(key)
            .or_else(|| map.get(&device.config_name(key).ok()?))
    }

    pub fn inputs(&self, device: Device) -> impl Iterator<Item = (&str, &Binding)> {
        self.bindings.0[device as usize]
            .iter()
            .map(|(key, binding)| (key.as_str(), binding))
    }

    pub fn bind(&mut self, device: Device, key: &str, text: &str) -> Result<(), String> {
        let key = device.config_name(key)?;
        let bindings = Arc::make_mut(&mut self.bindings.0[device as usize]);
        if text.trim().is_empty() {
            bindings.remove(&key);
        } else {
            let binding = Binding::parse(device, &key, text)?;
            bindings.insert(key, binding);
        }
        Ok(())
    }
}
