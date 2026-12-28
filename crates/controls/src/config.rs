use crate::{
    Command, Repeat, Track,
    command::{delay, plugin_name, speed, volume},
    parse_command,
};
use std::{collections::BTreeMap, env, fs, io, path::PathBuf, str::FromStr};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub resume: bool,
    pub speed: u16,
    pub audio_track: Track,
    pub audio_device: Option<String>,
    pub audio_layout: crate::AudioLayout,
    pub audio_delay: i32,
    pub subtitle_track: Track,
    pub subtitle_delay: i32,
    pub subtitle_size: u8,
    pub tone_mapping: bool,
    pub native_hdr: bool,
    pub auto_next: bool,
    pub autoplay: bool,
    pub volume: u8,
    pub muted: bool,
    pub repeat: Repeat,
    pub frame_limit_mib: usize,
    pub step_rate: u32,
    pub backstep_rate: u32,
    pub hwdec: bool,
    /// Ordered names of scripts in `plugins/<name>.lua` next to the config file.
    pub plugins: Vec<String>,
    bindings: BTreeMap<String, Command>,
}

impl Default for Config {
    fn default() -> Self {
        use Command::*;
        Self {
            resume: true,
            speed: 100,
            audio_track: Track::Auto,
            audio_device: None,
            audio_layout: crate::AudioLayout::Stereo,
            audio_delay: 0,
            subtitle_track: Track::Auto,
            subtitle_delay: 0,
            subtitle_size: 24,
            tone_mapping: true,
            native_hdr: false,
            autoplay: true,
            auto_next: true,
            volume: 100,
            muted: false,
            repeat: crate::Repeat::Off,
            frame_limit_mib: 128,
            step_rate: 30,
            backstep_rate: 15,
            hwdec: true,
            plugins: Vec::new(),
            bindings: [
                ("space", Toggle),
                ("up", VolumeUp),
                ("down", VolumeDown),
                ("m", Mute),
                ("a", NextAudio),
                ("s", NextSubtitle),
                ("[", SpeedDown),
                ("]", SpeedUp),
                ("0", Speed(100)),
                (",", Step(-1)),
                (".", Step(1)),
                ("left", Step(-1)),
                ("right", Step(1)),
                ("n", Next),
                ("p", Prev),
                ("i", Review(crate::Review::Loop(crate::LoopAction::A))),
                ("o", Review(crate::Review::Loop(crate::LoopAction::B))),
                ("u", Review(crate::Review::Loop(crate::LoopAction::Clear))),
                ("l", Review(crate::Review::Loop(crate::LoopAction::Toggle))),
                ("k", Review(crate::Review::Mark(String::new()))),
                ("r", Review(crate::Review::Pin)),
                ("c", Review(crate::Review::ToggleComparison)),
                ("f8", Review(crate::Review::SaveFrame(None))),
                ("esc", Quit),
            ]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v))
            .collect(),
        }
    }
}

fn key_name(key: &str) -> String {
    let name = key.to_ascii_lowercase();
    match name.as_str() {
        " " => "space".into(),
        "comma" => ",".into(),
        "period" => ".".into(),
        "escape" => "esc".into(),
        _ => name,
    }
}

impl Config {
    /// Return VCAT_CONFIG or %APPDATA%\vcat\config.toml, even if the file is absent.
    pub fn path() -> Option<PathBuf> {
        env::var_os("VCAT_CONFIG").map(PathBuf::from).or_else(|| {
            env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("vcat").join("config.toml"))
        })
    }

    /// A missing default file is fine. An explicit override must exist.
    pub fn load() -> Result<Self, String> {
        let Some(path) = Self::path() else {
            return Ok(Self::default());
        };
        match fs::read_to_string(&path) {
            Ok(text) => text
                .parse()
                .map_err(|e: String| format!("{}: {e}", path.display())),
            Err(e)
                if e.kind() == io::ErrorKind::NotFound && env::var_os("VCAT_CONFIG").is_none() =>
            {
                Ok(Self::default())
            }
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn binding(&self, key: &str) -> Option<Command> {
        self.bindings.get(&key_name(key)).cloned()
    }

    /// Active bindings after applying user overrides and removals.
    pub fn bindings(&self) -> impl Iterator<Item = (&str, &Command)> {
        self.bindings.iter().map(|(key, cmd)| (key.as_str(), cmd))
    }
}

impl FromStr for Config {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let root = text
            .parse::<toml_edit::DocumentMut>()
            .map_err(|e| e.to_string())?;
        let mut cfg = Self::default();
        let section = |name: &str| {
            root.get(name)
                .map(|v| {
                    v.as_table_like()
                        .ok_or_else(|| format!("[{name}] must be a table"))
                })
                .transpose()
        };
        if let Some(t) = section("playback")? {
            if let Some(v) = t.get("resume") {
                cfg.resume = v.as_bool().ok_or("playback.resume must be a boolean")?;
            }
            if let Some(v) = t.get("speed") {
                let value = v
                    .as_float()
                    .or_else(|| v.as_integer().map(|n| n as f64))
                    .ok_or("playback.speed must be numeric")?;
                cfg.speed = speed(value)?;
            }
            if let Some(v) = t.get("autoplay") {
                cfg.autoplay = v.as_bool().ok_or("playback.autoplay must be a boolean")?;
            }
            if let Some(v) = t.get("auto_next") {
                cfg.auto_next = v.as_bool().ok_or("playback.auto_next must be a boolean")?;
            }
            if let Some(v) = t.get("repeat") {
                cfg.repeat = v
                    .as_str()
                    .ok_or("playback.repeat must be a string")?
                    .parse()
                    .map_err(|e| format!("playback.{e}"))?;
            }
        }
        if let Some(t) = section("audio")? {
            if let Some(v) = t.get("layout") {
                cfg.audio_layout = v.as_str().ok_or("audio.layout must be a string")?.parse()?;
            }
            if let Some(v) = t.get("device") {
                let id = v
                    .as_str()
                    .filter(|id| !id.trim().is_empty() && !id.chars().any(char::is_control))
                    .ok_or("audio.device must be default or a Windows output endpoint ID")?;
                cfg.audio_device = (id != "default").then(|| id.to_owned());
            }
            if let Some(v) = t.get("track") {
                cfg.audio_track = track(v)?;
            }
            if let Some(v) = t.get("delay_ms") {
                cfg.audio_delay = delay(v.as_integer())?;
            }
            if let Some(v) = t.get("volume") {
                cfg.volume = volume(v.as_integer()).map_err(|e| format!("audio.{e}"))?;
            }
            if let Some(v) = t.get("muted") {
                cfg.muted = v.as_bool().ok_or("audio.muted must be a boolean")?;
            }
        }
        if let Some(t) = section("subtitle")? {
            if let Some(v) = t.get("track") {
                cfg.subtitle_track = track(v)?;
            }
            if let Some(v) = t.get("delay_ms") {
                cfg.subtitle_delay = delay(v.as_integer())?;
            }
            if let Some(v) = t.get("size") {
                cfg.subtitle_size =
                    v.as_integer()
                        .filter(|n| (12..=64).contains(n))
                        .ok_or("subtitle.size must be 12..64")? as u8;
            }
        }
        if let Some(v) = section("video")?.and_then(|t| t.get("tone_mapping")) {
            cfg.tone_mapping = match v.as_str() {
                Some("auto") => true,
                Some("off") => false,
                _ => return Err("video.tone_mapping must be auto or off".into()),
            };
        }
        if let Some(v) = section("video")?.and_then(|t| t.get("native_hdr")) {
            cfg.native_hdr = v.as_bool().ok_or("video.native_hdr must be a boolean")?;
        }
        if let Some(v) = section("video")?.and_then(|t| t.get("hwdec")) {
            cfg.hwdec = match v.as_str() {
                Some("auto") => true,
                Some("no") => false,
                _ => return Err("video.hwdec must be 'auto' or 'no'".into()),
            };
        }
        if let Some(v) = section("cache")?.and_then(|t| t.get("frame_limit_mib")) {
            cfg.frame_limit_mib = v
                .as_integer()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|&n| n <= usize::MAX / (1024 * 1024))
                .ok_or("cache.frame_limit_mib must be nonnegative and fit in usize bytes")?;
        }
        if let Some(t) = section("frame")? {
            for (name, rate) in [
                ("step_rate", &mut cfg.step_rate),
                ("backstep_rate", &mut cfg.backstep_rate),
            ] {
                if let Some(v) = t.get(name) {
                    *rate = v
                        .as_integer()
                        .filter(|n| (1..=1000).contains(n))
                        .ok_or_else(|| format!("frame.{name} must be an integer in 1..=1000"))?
                        as u32;
                }
            }
        }
        if let Some(v) = section("plugins")?.and_then(|t| t.get("enabled")) {
            let expected = "plugins.enabled must be an array of plugin names";
            for entry in v.as_array().ok_or(expected)? {
                let name = plugin_name(entry.as_str().ok_or(expected)?)
                    .map_err(|e| format!("plugins.enabled: {e}"))?;
                // Windows file names are usually case-insensitive. Load each script once.
                if cfg.plugins.iter().any(|p| p.eq_ignore_ascii_case(name)) {
                    return Err(format!("plugins.enabled: duplicate plugin '{name}'"));
                }
                cfg.plugins.push(name.into());
            }
        }
        if let Some(t) = section("keybinds")? {
            for (key, v) in t.iter() {
                let action = v
                    .as_str()
                    .ok_or_else(|| format!("keybinds.{key} must be a command string"))?
                    .trim();
                if action.is_empty() {
                    cfg.bindings.remove(&key_name(key));
                } else {
                    let cmd = parse_command(action).map_err(|e| format!("keybinds.{key}: {e}"))?;
                    cfg.bindings.insert(key_name(key), cmd);
                }
            }
        }
        Ok(cfg)
    }
}

fn track(v: &toml_edit::Item) -> Result<Track, String> {
    if let Some(n) = v.as_integer().filter(|n| *n > 0) {
        return Ok(Track::Number(n as usize));
    }
    v.as_str()
        .ok_or("expected track name or number")?
        .parse::<Track>()
        .map_err(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overrides_keep_untouched_defaults() {
        let cfg: Config = r#"
            [playback]
            autoplay = false
            [video]
            hwdec = "no"
            [cache]
            frame_limit_mib = 64
            [frame]
            backstep_rate = 10
            [keybinds]
            "," = "frame-step -2"
            n = ""
            K = "pause"
            [plugins]
            enabled = []
        "#
        .parse()
        .unwrap();
        assert!(cfg.auto_next && !cfg.autoplay && !cfg.hwdec);
        assert_eq!(
            (cfg.frame_limit_mib, cfg.step_rate, cfg.backstep_rate),
            (64, 30, 10)
        );
        assert_eq!(cfg.binding("k"), Some(Command::Pause));
        assert_eq!(cfg.binding("n"), None);
        assert_eq!(cfg.binding("comma"), Some(Command::Step(-2)));
        assert_eq!(cfg.binding("Space"), Some(Command::Toggle));
    }

    #[test]
    fn reports_bad_config() {
        for bad in [
            "[",
            "playback.autoplay=1",
            "frame=3",
            "cache.frame_limit_mib=-1",
            "frame.step_rate=0",
            "video.hwdec='yes'",
            "keybinds.a='unknown'",
        ] {
            assert!(bad.parse::<Config>().is_err(), "{bad}");
        }
    }
}
