use crate::{Binding, Device, config::profile_name};
use std::{ffi::OsString, fmt, path::PathBuf, str::FromStr};

/// Output supplied to the system audio mixer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AudioLayout {
    #[default]
    Stereo,
    Surround51,
    Surround71,
    Native,
}

impl AudioLayout {
    pub fn name(self) -> &'static str {
        match self {
            Self::Stereo => "stereo",
            Self::Surround51 => "5.1",
            Self::Surround71 => "7.1",
            Self::Native => "native",
        }
    }
}

impl FromStr for AudioLayout {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "stereo" => Ok(Self::Stereo),
            "5.1" => Ok(Self::Surround51),
            "7.1" => Ok(Self::Surround71),
            "native" => Ok(Self::Native),
            _ => Err("audio layout must be stereo, 5.1, 7.1 or native"),
        }
    }
}

/// Change in percentage points for volume-up and volume-down.
pub const VOLUME_STEP: u8 = 5;

const SETTINGS_PAGES: &[&str] = &[
    "playback",
    "video",
    "audio",
    "subtitle",
    "keys",
    "profiles",
    "plugins",
    "updates",
    "interface",
    "decoders",
    "mixer",
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Track {
    #[default]
    Auto,
    Off,
    Number(usize),
}

impl fmt::Display for Track {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auto => f.write_str("auto"),
            Self::Off => f.write_str("off"),
            Self::Number(n) => write!(f, "{n}"),
        }
    }
}
impl FromStr for Track {
    type Err = &'static str;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "auto" => Ok(Self::Auto),
            "off" => Ok(Self::Off),
            _ => s
                .parse()
                .ok()
                .filter(|n| *n > 0)
                .map(Self::Number)
                .ok_or("expected auto, off or a positive track number"),
        }
    }
}

pub(crate) fn speed(value: f64) -> Result<u16, &'static str> {
    let percent = value * 100.;
    if !(0.25..=4.).contains(&value) || (percent - percent.round()).abs() > 1e-6 {
        return Err("speed must be 0.25..4.00 with at most two decimals");
    }
    Ok(percent.round() as u16)
}

pub(crate) fn delay(ms: Option<i64>) -> Result<i32, &'static str> {
    ms.filter(|n| (-600_000..=600_000).contains(n))
        .map(|n| n as i32)
        .ok_or("delay must be -600000..600000 milliseconds")
}

fn toggle(s: &str) -> Result<bool, &'static str> {
    match s {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err("expected on or off"),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    #[default]
    Off,
    One,
    All,
}

impl FromStr for Repeat {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "off" => Ok(Self::Off),
            "one" => Ok(Self::One),
            "all" => Ok(Self::All),
            _ => Err("repeat must be 'off', 'one' or 'all'"),
        }
    }
}

impl fmt::Display for Repeat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Off => "off",
            Self::One => "one",
            Self::All => "all",
        })
    }
}

pub(crate) fn volume(value: Option<i64>) -> Result<u8, &'static str> {
    match value {
        Some(n @ 0..=100) => Ok(n as u8),
        _ => Err("volume must be an integer in 0..=100"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Speed(u16),
    SpeedUp,
    SpeedDown,
    Set(crate::Preference),
    Decoder {
        audio: bool,
        codec: String,
        decoder: String,
    },
    StepRate(u32),
    AudioTrack(Track),
    AudioDevice(Option<String>),
    AudioLayout(AudioLayout),
    NextAudio,
    AudioDelay(i32),
    Subtitle(Track),
    NextSubtitle,
    SubtitleAdd(PathBuf),
    SubtitleDelay(i32),
    SubtitleSize(u8),
    ToneMapping(bool),
    NativeHdr(bool),
    Autoplay(bool),
    AutoNext(bool),
    Resume(bool),
    Hwdec(bool),
    CacheLimit(usize),
    BackstepRate(u32),
    Rewind(bool),
    SaveSettings,
    Settings(Option<usize>),
    Bind(Device, String, String),
    Profile(String),
    SaveProfile(String),
    DeleteProfile(String),
    Toggle,
    Pause,
    Play,
    Volume(u8),
    VolumeUp,
    VolumeDown,
    Mute,
    Repeat(Repeat),
    Review(crate::Review),
    Step(i32),
    /// Absolute playback position in microseconds.
    Seek(i64),
    SeekForward,
    SeekBackward,
    Next,
    Prev,
    Open(PathBuf),
    Activate,
    Status,
    Get(String),
    Plugin(String),
    EnablePlugin(String, bool),
    PluginOption(String, String, Option<String>),
    ReloadPlugins,
    Quit,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Cli {
    Open(PathBuf),
    Ctl(Command),
    Update { download: bool },
    Help,
    Version,
}

/// Parse arguments after the program name. Use -- to open a file named "ctl".
pub fn parse_cli(mut args: impl Iterator<Item = OsString>) -> Result<Cli, String> {
    let Some(first) = args.next() else {
        return Ok(Cli::Help);
    };
    let cli = match first.to_str() {
        Some("--help" | "-h") => Cli::Help,
        Some("--version" | "-V") => Cli::Version,
        Some("update") => match args.next() {
            None => Cli::Open(first.into()),
            Some(flag) if flag == "--check" => Cli::Update { download: false },
            Some(flag) if flag == "--download" => Cli::Update { download: true },
            Some(_) => return Err("expected update --check or update --download".into()),
        },
        Some("ctl") => {
            let name = args.next().ok_or("expected a command after ctl")?;
            let mut arg = args.next();
            if matches!(
                name.to_str(),
                Some("bind" | "mouse-bind" | "plugin" | "plugins")
            ) && let Some(first) = arg.as_mut()
            {
                for part in args.by_ref() {
                    first.push(" ");
                    first.push(part);
                }
            }
            if matches!(
                name.to_str(),
                Some("playlist-move" | "pan" | "loop" | "compare" | "set")
            ) && let Some(extra) = args.next()
            {
                let a = arg.as_mut().ok_or("missing first argument")?;
                a.push(" ");
                a.push(extra);
            }
            Cli::Ctl(if name == "open" || name == "subtitle-add" {
                let path = path_arg(arg)?;
                if name == "open" {
                    Command::Open(path)
                } else {
                    Command::SubtitleAdd(path)
                }
            } else {
                let arg = arg
                    .as_deref()
                    .map(|s| s.to_str().ok_or("invalid argument"))
                    .transpose()?;
                command(name.to_str().ok_or("invalid command")?, arg)?
            })
        }
        Some("--") => Cli::Open(path_arg(args.next())?),
        Some(flag) if flag.starts_with('-') => return Err(format!("unknown option: {flag}")),
        _ => Cli::Open(path_arg(Some(first))?),
    };
    if args.next().is_some() {
        return Err("unexpected extra argument".into());
    }
    Ok(cli)
}

fn path_arg(arg: Option<OsString>) -> Result<PathBuf, String> {
    arg.filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| "expected a path".into())
}

/// Parse one control command, e.g. `frame-step -1`, without the CLI prefix.
pub fn parse_command(text: &str) -> Result<Command, String> {
    let (name, arg) = match text.split_once(char::is_whitespace) {
        Some((name, rest)) => (name, Some(rest.trim_start())),
        None => (text, None),
    };
    command(name, arg)
}

// FFmpeg names include leading digits (4xm) and hyphens (libvpx-vp9).
// Availability and codec compatibility depend on the loaded FFmpeg build.
fn decoder_token(name: &str) -> bool {
    // FFmpeg registers ACELP.KELVIN with a literal dot in both names.
    // Keep all other dots reserved for section separators.
    if name == "acelp.kelvin" {
        return true;
    }
    matches!(name.as_bytes().first(), Some(b'a'..=b'z' | b'0'..=b'9'))
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// Split a decoder preference key into its audio flag and codec name.
pub fn decoder_key(key: &str) -> Option<(bool, &str)> {
    let (section, codec) = key.split_once(".decoders.")?;
    let audio = match section {
        "video" => false,
        "audio" => true,
        _ => return None,
    };
    decoder_token(codec).then_some((audio, codec))
}

pub(crate) fn validate_decoder(
    audio: bool,
    codec: &str,
    decoder: &str,
) -> Result<(), &'static str> {
    if !decoder_token(codec) || !decoder_token(decoder) {
        return Err("expected lowercase FFmpeg codec and decoder names");
    }
    if audio && matches!(decoder, "cpu" | "gpu") {
        return Err("cpu and gpu are video decoder choices only");
    }
    Ok(())
}

pub fn plugin_name(name: &str) -> Result<&str, &'static str> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(
            "plugin name must contain only ASCII letters, digits, '_' or '-' and cannot be empty",
        );
    }
    Ok(name)
}

fn plugin_invocation(text: &str) -> Result<&str, &'static str> {
    if text.len() > 4096 || text.chars().any(char::is_control) {
        return Err("plugin call must be a single line of at most 4096 bytes");
    }
    plugin_name(text.split_once(' ').map_or(text, |(key, _)| key))?;
    Ok(text)
}

fn command(name: &str, arg: Option<&str>) -> Result<Command, String> {
    use Command::*;
    Ok(match (name, arg) {
        ("speed", Some(n)) => Speed(speed(n.parse().map_err(|_| "expected speed multiplier")?)?),
        ("speed-up", None) => SpeedUp,
        ("speed-down", None) => SpeedDown,
        ("set", Some(pair)) => {
            let (key, value) = pair
                .split_once(' ')
                .ok_or("expected set section.key value")?;
            if let Some((audio, codec)) = decoder_key(key) {
                validate_decoder(audio, codec, value)?;
                Decoder {
                    audio,
                    codec: codec.into(),
                    decoder: value.into(),
                }
            } else {
                Set(crate::Preference::parse(key, value)?)
            }
        }
        ("step-rate", Some(n)) => StepRate(
            n.parse()
                .ok()
                .filter(|n| (1..=1000).contains(n))
                .ok_or("step-rate must be 1..1000")?,
        ),
        ("audio-track", Some(n)) => AudioTrack(n.parse()?),
        ("audio-layout", Some(n)) => AudioLayout(n.parse()?),
        ("audio-device", Some("default")) => AudioDevice(None),
        ("audio-device", Some(id))
            if !id.trim().is_empty() && !id.chars().any(char::is_control) =>
        {
            AudioDevice(Some(id.into()))
        }
        ("audio-next", None) => NextAudio,
        ("audio-delay", Some(n)) => AudioDelay(delay(n.parse().ok())?),
        ("subtitle", Some(n)) => Subtitle(n.parse()?),
        ("subtitle-next", None) => NextSubtitle,
        ("subtitle-add", Some(path)) if !path.is_empty() => SubtitleAdd(path.into()),
        ("subtitle-delay", Some(n)) => SubtitleDelay(delay(n.parse().ok())?),
        ("subtitle-size", Some(n)) => SubtitleSize(
            n.parse()
                .ok()
                .filter(|x| (12..=64).contains(x))
                .ok_or("subtitle-size must be 12..64")?,
        ),
        ("tone-mapping", Some("auto")) => ToneMapping(true),
        ("native-hdr", Some(s)) => NativeHdr(toggle(s)?),
        ("tone-mapping", Some("off")) => ToneMapping(false),
        ("hwdec", Some("auto")) => Hwdec(true),
        ("hwdec", Some("no")) => Hwdec(false),
        ("autoplay", Some(n)) => Autoplay(toggle(n)?),
        ("auto-next", Some(n)) => AutoNext(toggle(n)?),
        ("resume", Some(n)) => Resume(toggle(n)?),
        ("cache-limit", Some(n)) => CacheLimit(
            n.parse()
                .ok()
                .filter(|n| *n <= usize::MAX / 1048576)
                .ok_or("expected a valid MiB limit")?,
        ),
        ("rewind", Some(n)) => Rewind(toggle(n)?),
        ("backstep-rate", Some(n)) => BackstepRate(
            n.parse()
                .ok()
                .filter(|n| (1..=1000).contains(n))
                .ok_or("backstep-rate must be 1..1000")?,
        ),
        ("save-settings", None) => SaveSettings,
        ("settings", None) => Settings(Some(0)),
        ("settings", Some("off")) => Settings(None),
        ("settings", Some(page)) => Settings(Some(
            SETTINGS_PAGES
                .iter()
                .position(|&s| s == page)
                .ok_or("unknown settings tab")?,
        )),
        ("profile", Some(name)) => Profile(profile_name(name)?.into()),
        ("profile-save", Some(name)) => SaveProfile(profile_name(name)?.into()),
        ("profile-delete", Some(name)) => DeleteProfile(profile_name(name)?.into()),
        ("bind" | "mouse-bind" | "unbind" | "mouse-unbind", Some(arg)) => {
            let device = if name.starts_with("mouse-") {
                Device::Mouse
            } else {
                Device::Keyboard
            };
            let (key, action) = if name.ends_with("unbind") {
                (device.normalize(arg)?, "")
            } else {
                let (key, text) = arg
                    .split_once(char::is_whitespace)
                    .ok_or("expected an input and a command")?;
                let key = device.normalize(key)?;
                Binding::parse(device, &key, text)?;
                (key, text.trim())
            };
            Bind(device, key, action.into())
        }
        ("toggle", None) => Toggle,
        ("pause", None) => Pause,
        ("play", None) => Play,
        ("volume", Some(n)) => Volume(volume(n.parse().ok())?),
        ("volume-up", None) => VolumeUp,
        ("volume-down", None) => VolumeDown,
        ("mute", None) => Mute,
        ("repeat", Some(mode)) => Repeat(mode.parse()?),
        ("next", None) => Next,
        ("prev", None) => Prev,
        ("activate", None) => Activate,
        ("status", None) => Status,
        ("quit", None) => Quit,
        ("plugin", Some(text)) => Plugin(plugin_invocation(text)?.into()),
        ("plugins", Some("reload")) => ReloadPlugins,
        ("plugins", Some(args)) => {
            let mut parts = args.splitn(4, ' ');
            let verb = parts.next().unwrap();
            let name = plugin_name(parts.next().unwrap_or_default())?.to_owned();
            match (verb, parts.next(), parts.next()) {
                ("enable" | "disable", None, None) => EnablePlugin(name, verb == "enable"),
                ("set", Some(key), Some(text)) => PluginOption(
                    name,
                    plugin_name(key)?.into(),
                    Some(crate::PluginValue::text(text)?.into()),
                ),
                ("reset", Some(key), None) => PluginOption(name, plugin_name(key)?.into(), None),
                _ => return Err(
                    "expected plugins enable|disable NAME, set NAME KEY VALUE or reset NAME KEY"
                        .into(),
                ),
            }
        }
        ("get", Some(key)) if !key.is_empty() && !key.contains(char::is_whitespace) => {
            Get(key.into())
        }
        ("open", Some(path)) if !path.is_empty() => Open(path.into()),
        ("frame-step", Some(n)) => Step(
            n.parse::<i32>()
                .ok()
                .filter(|&n| n != 0 && n != i32::MIN)
                .ok_or("frame-step expects a nonzero signed frame count")?,
        ),
        ("seek-forward", None) => SeekForward,
        ("seek-backward", None) => SeekBackward,
        ("seek", Some(seconds)) => Seek(
            micros(seconds)
                .ok_or("seek expects nonnegative seconds with up to 6 fractional digits")?,
        ),
        _ => Review(crate::Review::parse(name, arg)?),
    })
}

// Keep the CLI and the pipe exact even for long durations.
pub(crate) fn micros(value: &str) -> Option<i64> {
    let (s, fraction) = value.split_once('.').unwrap_or((value, ""));
    if s.is_empty()
        || fraction.len() > 6
        || !s
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole = s.parse::<i64>().ok()?.checked_mul(1_000_000)?;
    whole.checked_add(format!("{fraction:0<6}").parse().ok()?)
}

impl Command {
    /// Format a command for the local control pipe or a shortcut reference.
    pub fn request(&self) -> Result<String, String> {
        use Command::*;
        Ok(match self {
            Speed(n) => format!("speed {}.{:02}", n / 100, n % 100),
            SpeedUp => "speed-up".into(),
            SpeedDown => "speed-down".into(),
            Set(pref) => pref.request(),
            Decoder {
                audio,
                codec,
                decoder,
            } => {
                validate_decoder(*audio, codec, decoder)?;
                let section = if *audio { "audio" } else { "video" };
                format!("set {section}.decoders.{codec} {decoder}")
            }
            StepRate(n) => format!("step-rate {n}"),
            AudioTrack(t) => format!("audio-track {t}"),
            AudioLayout(layout) => format!("audio-layout {}", layout.name()),
            AudioDevice(id) => format!("audio-device {}", id.as_deref().unwrap_or("default")),
            NextAudio => "audio-next".into(),
            AudioDelay(n) => format!("audio-delay {n}"),
            Subtitle(t) => format!("subtitle {t}"),
            NextSubtitle => "subtitle-next".into(),
            SubtitleDelay(n) => format!("subtitle-delay {n}"),
            SubtitleSize(n) => format!("subtitle-size {n}"),
            ToneMapping(auto) => format!("tone-mapping {}", if *auto { "auto" } else { "off" }),
            NativeHdr(v) => format!("native-hdr {}", if *v { "on" } else { "off" }),
            Hwdec(auto) => format!("hwdec {}", if *auto { "auto" } else { "no" }),
            Autoplay(v) => format!("autoplay {}", if *v { "on" } else { "off" }),
            AutoNext(v) => format!("auto-next {}", if *v { "on" } else { "off" }),
            Resume(v) => format!("resume {}", if *v { "on" } else { "off" }),
            CacheLimit(n) => format!("cache-limit {n}"),
            BackstepRate(n) => format!("backstep-rate {n}"),
            Rewind(v) => format!("rewind {}", if *v { "on" } else { "off" }),
            SaveSettings => "save-settings".into(),
            Settings(None) => "settings off".into(),
            Settings(Some(i)) => format!(
                "settings {}",
                SETTINGS_PAGES.get(*i).ok_or("unknown settings tab")?
            ),
            Profile(name) => format!("profile {}", profile_name(name)?),
            SaveProfile(name) => format!("profile-save {}", profile_name(name)?),
            DeleteProfile(name) => format!("profile-delete {}", profile_name(name)?),
            Bind(device, key, text) => {
                let prefix = if *device == Device::Mouse {
                    "mouse-"
                } else {
                    ""
                };
                let key = device.normalize(key)?;
                if text.is_empty() {
                    format!("{prefix}unbind {key}")
                } else {
                    format!("{prefix}bind {key} {text}")
                }
            }
            Toggle => "toggle".into(),
            Pause => "pause".into(),
            Play => "play".into(),
            Volume(n) => format!("volume {}", volume(Some(i64::from(*n)))?),
            VolumeUp => "volume-up".into(),
            VolumeDown => "volume-down".into(),
            Mute => "mute".into(),
            Repeat(mode) => format!("repeat {mode}"),
            Review(action) => action.request()?,
            Next => "next".into(),
            Prev => "prev".into(),
            Activate => "activate".into(),
            Status => "status".into(),
            Quit => "quit".into(),
            Step(n) => format!("frame-step {n}"),
            Seek(t) if *t >= 0 => format!("seek {}.{:06}", t / 1_000_000, t % 1_000_000),
            Seek(_) => return Err("negative seek".into()),
            SeekForward => "seek-forward".into(),
            SeekBackward => "seek-backward".into(),
            Get(key) => format!("get {key}"),
            Plugin(name) => format!("plugin {}", plugin_invocation(name)?),
            EnablePlugin(name, enable) => format!(
                "plugins {} {}",
                if *enable { "enable" } else { "disable" },
                plugin_name(name)?
            ),
            PluginOption(name, key, value) => {
                let (name, key) = (plugin_name(name)?, plugin_name(key)?);
                match value {
                    Some(text) => format!(
                        "plugins set {name} {key} {}",
                        crate::PluginValue::text(text)?
                    ),
                    None => format!("plugins reset {name} {key}"),
                }
            }
            ReloadPlugins => "plugins reload".into(),
            Open(path) | SubtitleAdd(path) => {
                // The caller and the player need not have the same working directory.
                let path = std::path::absolute(path).map_err(|e| e.to_string())?;
                let verb = if matches!(self, Self::Open(_)) {
                    "open"
                } else {
                    "subtitle-add"
                };
                format!("{verb} {}", path.to_str().ok_or("invalid Unicode path")?)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Cli, String> {
        parse_cli(args.iter().map(OsString::from))
    }

    #[test]
    fn paths_and_controls() {
        let path = r"C:\動画 1\第2話.mkv";
        assert_eq!(parse(&[path]).unwrap(), Cli::Open(path.into()));
        assert_eq!(parse(&["--", "ctl"]).unwrap(), Cli::Open("ctl".into()));
        assert_eq!(
            parse(&["ctl", "open", path]).unwrap(),
            Cli::Ctl(Command::Open(path.into()))
        );
        assert_eq!(
            parse(&["ctl", "frame-step", "-1"]).unwrap(),
            Cli::Ctl(Command::Step(-1))
        );
        assert_eq!(
            parse(&["ctl", "get", "frame"]).unwrap(),
            Cli::Ctl(Command::Get("frame".into()))
        );
        assert_eq!(
            parse(&["ctl", "seek", "12.000001"]).unwrap(),
            Cli::Ctl(Command::Seek(12_000_001))
        );
    }

    #[test]
    fn reject_invalid_or_ambiguous_arguments() {
        for args in [
            &["ctl"][..],
            &["--"],
            &[""],
            &["--bad"],
            &["a", "b"],
            &["ctl", "pause", "extra"],
            &["ctl", "activate", "extra"],
            &["ctl", "frame-step", "0"],
            &["ctl", "get"],
            &["ctl", "seek", "-1"],
            &["ctl", "seek", "NaN"],
            &["ctl", "seek", "1.1234567"],
            &["ctl", "seek", "99999999999999999"],
        ] {
            assert!(parse(args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn media_commands_round_trip_over_the_wire() {
        for input in [
            "activate",
            "speed 0.25",
            "speed 1.33",
            "speed 4",
            "speed-up",
            "speed-down",
            "audio-track auto",
            "plugin align -3",
            "plugin show ラベル 2",
            "plugins reload",
            "audio-layout stereo",
            "audio-layout 5.1",
            "audio-layout 7.1",
            "audio-layout native",
            "audio-device default",
            "audio-device {0.0.0.00000000}.{test-id}",
            "audio-track 2",
            "audio-delay -300",
            "audio-next",
            "subtitle off",
            "subtitle-next",
            "subtitle 3",
            "subtitle-size 40",
            "subtitle-delay 200",
            #[cfg(windows)]
            "subtitle-add C:\\字幕 1\\日本語.ass",
            #[cfg(unix)]
            "subtitle-add /tmp/字幕 1/日本語.ass",
            "resume off",
            "autoplay off",
            "auto-next on",
            "hwdec no",
            "cache-limit 0",
            "rewind on",
            "rewind off",
            "backstep-rate 24",
            "backstep-rate 30",
            "tone-mapping auto",
            "native-hdr on",
            "save-settings",
            "settings",
            "settings off",
            "settings video",
            "settings audio",
            "settings subtitle",
            "settings keys",
        ] {
            let cmd = parse_command(input).unwrap();
            assert_eq!(
                parse_command(&cmd.request().unwrap()).unwrap(),
                cmd,
                "{input}"
            );
        }
        for input in [
            "speed 0",
            "speed 4.1",
            "speed NaN",
            "speed 1.012",
            "subtitle 0",
            "audio-track -1",
            "subtitle-size 65",
            "audio-layout 9.0",
            "audio-delay 600001",
            "resume false",
            "native-hdr auto",
            "settings exit",
            "cache-limit -1",
            "rewind",
            "rewind backwards",
            "backstep-rate 0",
            "backstep-rate 1001",
            "backstep-rate 29.97",
        ] {
            assert!(parse_command(input).is_err(), "{input}");
        }
    }
}
