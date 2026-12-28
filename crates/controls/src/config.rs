use crate::{
    Command, Repeat,
    command::{plugin_name, volume},
    parse_command,
};
use std::{collections::BTreeMap, env, fs, io, path::PathBuf, str::FromStr};

#[derive(Clone, Debug)]
pub struct Config {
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
                (",", Step(-1)),
                (".", Step(1)),
                ("left", Step(-1)),
                ("right", Step(1)),
                ("n", Next),
                ("p", Prev),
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
}

impl FromStr for Config {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let root = text.parse::<toml::Table>().map_err(|e| e.to_string())?;
        let mut cfg = Self::default();
        let section = |name: &str| {
            root.get(name)
                .map(|v| {
                    v.as_table()
                        .ok_or_else(|| format!("[{name}] must be a table"))
                })
                .transpose()
        };
        if let Some(t) = section("playback")? {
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
            if let Some(v) = t.get("volume") {
                cfg.volume = volume(v.as_integer()).map_err(|e| format!("audio.{e}"))?;
            }
            if let Some(v) = t.get("muted") {
                cfg.muted = v.as_bool().ok_or("audio.muted must be a boolean")?;
            }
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
            for (key, v) in t {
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
