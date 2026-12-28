use std::{ffi::OsString, fmt, path::PathBuf, str::FromStr};

/// Change in percentage points for volume-up and volume-down.
pub const VOLUME_STEP: u8 = 5;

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
    Toggle,
    Pause,
    Play,
    Volume(u8),
    VolumeUp,
    VolumeDown,
    Mute,
    Repeat(Repeat),
    Step(i32),
    /// Absolute playback position in microseconds.
    Seek(i64),
    Next,
    Prev,
    Open(PathBuf),
    Status,
    Get(String),
    Plugin(String),
    Quit,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Cli {
    Open(PathBuf),
    Ctl(Command),
    Help,
}

/// Parse arguments after the program name. Use -- to open a file named "ctl".
pub fn parse_cli(mut args: impl Iterator<Item = OsString>) -> Result<Cli, String> {
    let Some(first) = args.next() else {
        return Ok(Cli::Help);
    };
    let cli = match first.to_str() {
        Some("--help" | "-h") => Cli::Help,
        Some("ctl") => {
            let name = args.next().ok_or("expected a command after ctl")?;
            let arg = args.next();
            Cli::Ctl(if name == "open" {
                Command::Open(path_arg(arg)?)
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

pub(crate) fn plugin_name(name: &str) -> Result<&str, &'static str> {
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

fn command(name: &str, arg: Option<&str>) -> Result<Command, String> {
    use Command::*;
    Ok(match (name, arg) {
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
        ("status", None) => Status,
        ("quit", None) => Quit,
        ("plugin", Some(name)) => Plugin(plugin_name(name)?.into()),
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
        ("seek", Some(seconds)) => Seek(
            micros(seconds)
                .ok_or("seek expects nonnegative seconds with up to 6 fractional digits")?,
        ),
        _ => return Err(format!("invalid command or arguments: {name}")),
    })
}

// Keep the CLI and the pipe exact even for long durations.
fn micros(value: &str) -> Option<i64> {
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

#[cfg(windows)]
impl Command {
    pub(crate) fn request(&self) -> Result<String, String> {
        use Command::*;
        Ok(match self {
            Toggle => "toggle".into(),
            Pause => "pause".into(),
            Play => "play".into(),
            Volume(n) => format!("volume {}", volume(Some(i64::from(*n)))?),
            VolumeUp => "volume-up".into(),
            VolumeDown => "volume-down".into(),
            Mute => "mute".into(),
            Repeat(mode) => format!("repeat {mode}"),
            Next => "next".into(),
            Prev => "prev".into(),
            Status => "status".into(),
            Quit => "quit".into(),
            Step(n) => format!("frame-step {n}"),
            Seek(t) if *t >= 0 => format!("seek {}.{:06}", t / 1_000_000, t % 1_000_000),
            Seek(_) => return Err("negative seek".into()),
            Get(key) => format!("get {key}"),
            Plugin(name) => format!("plugin {}", plugin_name(name)?),
            Open(path) => {
                // The caller and the player need not have the same working directory.
                let path = std::path::absolute(path).map_err(|e| e.to_string())?;
                format!("open {}", path.to_str().ok_or("invalid Unicode path")?)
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
}
