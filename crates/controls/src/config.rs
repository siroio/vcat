use crate::{
    Device, Repeat, Track,
    bindings::Bindings,
    command::{delay, plugin_name, speed, validate_decoder, volume},
};
use std::{collections::BTreeMap, env, fs, io, path::PathBuf, str::FromStr, sync::Arc};
use toml_edit::{DocumentMut, TableLike};

pub const DEFAULT_PROFILE: &str = "default";

/// The same three scalar types are understood by Lua, TOML and the controls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PluginValue {
    Boolean(bool),
    Integer(i64),
    Text(String),
}

impl PluginValue {
    pub fn text(text: &str) -> Result<&str, &'static str> {
        if text.chars().count() > 256
            || text
                .chars()
                .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
        {
            return Err("プラグインの文字列は1行256文字までです");
        }
        Ok(text)
    }

    pub fn parse_input(&self, text: &str) -> Result<Self, &'static str> {
        match self {
            Self::Boolean(_) => text
                .parse()
                .map(Self::Boolean)
                .map_err(|_| "true または false を指定してください"),
            Self::Integer(_) => text
                .parse()
                .map(Self::Integer)
                .map_err(|_| "整数を指定してください"),
            Self::Text(_) => Ok(Self::Text(Self::text(text)?.into())),
        }
    }
}

impl std::fmt::Display for PluginValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Boolean(v) => v.fmt(f),
            Self::Integer(v) => v.fmt(f),
            Self::Text(v) => f.write_str(v),
        }
    }
}

pub(crate) fn profile_name(name: &str) -> Result<&str, &'static str> {
    if name.trim() != name
        || !(1..=64).contains(&name.chars().count())
        || name.chars().any(char::is_control)
    {
        return Err("プロファイル名は前後に空白を含まない1～64文字で指定してください");
    }
    Ok(name)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub options: crate::Options,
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
    pub video_decoders: BTreeMap<String, String>,
    pub audio_decoders: BTreeMap<String, String>,
    /// Ordered names of scripts in `plugins/<name>.lua` next to the config file.
    pub plugins: Vec<String>,
    pub plugin_options: BTreeMap<String, BTreeMap<String, PluginValue>>,
    pub profile: String,
    pub profiles: Arc<[String]>,
    pub(crate) bindings: Bindings,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            options: crate::Options::default(),
            resume: false,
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
            volume: 30,
            muted: false,
            repeat: crate::Repeat::Off,
            frame_limit_mib: 128,
            step_rate: 30,
            backstep_rate: 30,
            hwdec: true,
            video_decoders: BTreeMap::new(),
            audio_decoders: BTreeMap::new(),
            plugins: Vec::new(),
            plugin_options: BTreeMap::new(),
            profile: DEFAULT_PROFILE.into(),
            profiles: Arc::new([DEFAULT_PROFILE.into()]),
            bindings: Bindings::default(),
        }
    }
}

impl Config {
    pub fn decoder(&self, audio: bool, codec: &str) -> &str {
        let rules = if audio {
            &self.audio_decoders
        } else {
            &self.video_decoders
        };
        rules.get(codec).map_or("auto", String::as_str)
    }

    /// Keep explicit "auto" entries so profiles can override a default rule.
    pub fn set_decoder(&mut self, audio: bool, codec: &str, decoder: &str) -> Result<(), String> {
        validate_decoder(audio, codec, decoder)?;
        let rules = if audio {
            &mut self.audio_decoders
        } else {
            &mut self.video_decoders
        };
        rules.insert(codec.into(), decoder.into());
        Ok(())
    }

    /// Use VCAT_CONFIG or the per-user application directory, even for the first launch.
    pub fn path() -> Option<PathBuf> {
        env::var_os("VCAT_CONFIG").map(PathBuf::from).or_else(|| {
            #[cfg(target_os = "macos")]
            let base = env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join("Library/Application Support"));
            #[cfg(not(target_os = "macos"))]
            let base = env::var_os("APPDATA").map(PathBuf::from);
            base.map(|dir| dir.join("vcat").join("config.toml"))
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

    pub(crate) fn from_document(doc: &DocumentMut, selected: Option<&str>) -> Result<Self, String> {
        let active = match selected {
            Some(name) => profile_name(name)?,
            None => doc
                .get("profile")
                .map(|v| v.as_table_like().ok_or("[profile] must be a table"))
                .transpose()?
                .and_then(|t| t.get("active"))
                .map(|v| v.as_str().ok_or("profile.active must be a name"))
                .transpose()?
                .unwrap_or(DEFAULT_PROFILE),
        };
        let mut cfg = Self::default();
        cfg.apply(doc.as_table())?;
        if let Some(profiles) = doc.get("profiles") {
            let table = profiles
                .as_table_like()
                .ok_or("[profiles] must be a table")?;
            let mut names = vec![DEFAULT_PROFILE.to_owned()];
            for (name, value) in table.iter() {
                if profile_name(name)? == DEFAULT_PROFILE {
                    return Err("default は標準設定の予約名です".into());
                }
                let profile = value
                    .as_table_like()
                    .ok_or_else(|| format!("profiles.{name} must be a table"))?;
                names.push(name.to_owned());
                if name == active {
                    cfg.profile = name.to_owned();
                    cfg.apply(profile)
                        .map_err(|e| format!("profiles.{name}: {e}"))?;
                }
            }
            cfg.profiles = names.into();
        }
        if cfg.profile != active {
            return Err(format!("プロファイルが見つかりません: {active}"));
        }
        Ok(cfg)
    }

    fn apply(&mut self, root: &dyn TableLike) -> Result<(), String> {
        let cfg = self;
        cfg.options.read(root)?;
        let section = |name: &str| {
            root.get(name)
                .map(|v| {
                    v.as_table_like()
                        .ok_or_else(|| format!("[{name}] must be a table"))
                })
                .transpose()
        };
        for (name, audio) in [("video", false), ("audio", true)] {
            if let Some(decoders) = section(name)?.and_then(|t| t.get("decoders")) {
                let rules = decoders
                    .as_table_like()
                    .ok_or_else(|| format!("{name}.decoders must be a table"))?;
                for (codec, item) in rules.iter() {
                    let decoder = item
                        .as_str()
                        .ok_or_else(|| format!("{name}.decoders.{codec} must be a string"))?;
                    cfg.set_decoder(audio, codec, decoder)
                        .map_err(|e| format!("{name}.decoders.{codec}: {e}"))?;
                }
            }
        }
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
                    .ok_or("audio.device must be default or an output device ID")?;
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
        // Script enablement is global. Merely switching profiles must never run new code.
        if cfg.profile == DEFAULT_PROFILE
            && let Some(v) = section("plugins")?.and_then(|t| t.get("enabled"))
        {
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
        if cfg.profile == DEFAULT_PROFILE
            && let Some(options) = section("plugins")?.and_then(|t| t.get("options"))
        {
            for (name, fields) in options
                .as_table_like()
                .ok_or("plugins.options must be a table")?
                .iter()
            {
                plugin_name(name)?;
                let fields = fields
                    .as_table_like()
                    .ok_or_else(|| format!("plugins.options.{name} must be a table"))?;
                for (key, v) in fields.iter() {
                    plugin_name(key)?;
                    let parsed = if let Some(v) = v.as_bool() {
                        PluginValue::Boolean(v)
                    } else if let Some(v) = v.as_integer() {
                        PluginValue::Integer(v)
                    } else if let Some(v) = v.as_str() {
                        PluginValue::Text(PluginValue::text(v)?.into())
                    } else {
                        return Err(format!(
                            "plugins.options.{name}.{key}: expected a boolean, integer or string"
                        ));
                    };
                    cfg.plugin_options
                        .entry(name.into())
                        .or_default()
                        .insert(key.into(), parsed);
                }
            }
        }
        for device in [Device::Keyboard, Device::Mouse] {
            let name = device.section();
            if let Some(t) = section(name)? {
                for (key, v) in t.iter() {
                    let action = v
                        .as_str()
                        .ok_or_else(|| format!("{name}.{key} must be a command string"))?;
                    cfg.bind(device, key, action)
                        .map_err(|e| format!("{name}.{key}: {e}"))?;
                }
            }
        }
        Ok(())
    }
}

impl FromStr for Config {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let root = text.parse::<DocumentMut>().map_err(|e| e.to_string())?;
        Self::from_document(&root, None)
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
    use crate::Command;

    #[test]
    fn reverse_rate_can_follow_thirty_or_twenty_four_frame_footage() {
        assert_eq!(Config::default().backstep_rate, 30);
        let config: Config = "frame.backstep_rate = 24".parse().unwrap();
        assert_eq!(config.backstep_rate, 24);
    }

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
