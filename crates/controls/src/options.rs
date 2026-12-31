use toml_edit::{Item, TableLike, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionColor {
    White,
    Amber,
    Mint,
    Blue,
}

impl CaptionColor {
    pub fn name(self) -> &'static str {
        match self {
            Self::White => "white",
            Self::Amber => "amber",
            Self::Mint => "mint",
            Self::Blue => "blue",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StereoMode {
    #[default]
    Normal,
    Swap,
    Mono,
    Left,
    Right,
}

impl StereoMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Swap => "swap",
            Self::Mono => "mono",
            Self::Left => "left",
            Self::Right => "right",
        }
    }
}

// TOML input stays typed. Only the command line accepts strings like "on".
enum Input<'a> {
    Config(&'a Item),
    Command(&'a str),
}

impl<'a> Input<'a> {
    fn integer(self) -> Option<i64> {
        match self {
            Self::Config(v) => v.as_integer(),
            Self::Command(s) => s.parse().ok(),
        }
    }

    fn text(self) -> Option<&'a str> {
        match self {
            Self::Config(v) => v.as_str(),
            Self::Command(s) => Some(s),
        }
    }
}

fn flag(input: Input) -> Result<bool, String> {
    match input {
        Input::Config(v) => v.as_bool(),
        Input::Command("on" | "true") => Some(true),
        Input::Command("off" | "false") => Some(false),
        Input::Command(_) => None,
    }
    .ok_or_else(|| "expected a boolean".into())
}

fn number<const MIN: i64, const MAX: i64, T: TryFrom<i64>>(input: Input) -> Result<T, String> {
    input
        .integer()
        .filter(|v| (MIN..=MAX).contains(v))
        .and_then(|v| v.try_into().ok())
        .ok_or_else(|| format!("expected an integer in {MIN}..={MAX}"))
}

fn width(input: Input) -> Result<u16, String> {
    match number::<0, 7680, _>(input)? {
        1..540 => Err("expected 0 (automatic) or 540..=7680".into()),
        w => Ok(w),
    }
}

fn sample_rate(input: Input) -> Result<u32, String> {
    match input.integer() {
        Some(rate @ (0 | 44100 | 48000 | 88200 | 96000 | 176400 | 192000)) => Ok(rate as u32),
        _ => Err("expected 0 (automatic), 44100, 48000, 88200, 96000, 176400 or 192000".into()),
    }
}

fn stereo(input: Input) -> Result<StereoMode, String> {
    match input.text() {
        Some("normal") => Ok(StereoMode::Normal),
        Some("swap") => Ok(StereoMode::Swap),
        Some("mono") => Ok(StereoMode::Mono),
        Some("left") => Ok(StereoMode::Left),
        Some("right") => Ok(StereoMode::Right),
        _ => Err("expected normal, swap, mono, left or right".into()),
    }
}

fn color(input: Input) -> Result<CaptionColor, String> {
    match input.text() {
        Some("white") => Ok(CaptionColor::White),
        Some("amber") => Ok(CaptionColor::Amber),
        Some("mint") => Ok(CaptionColor::Mint),
        Some("blue") => Ok(CaptionColor::Blue),
        _ => Err("expected white, amber, mint or blue".into()),
    }
}

trait Setting: Copy {
    fn value(self) -> Value;
    fn output(self) -> String;
    fn argument(self) -> String {
        self.output()
    }
}

impl Setting for bool {
    fn value(self) -> Value {
        self.into()
    }
    fn output(self) -> String {
        self.to_string()
    }
    fn argument(self) -> String {
        if self { "on" } else { "off" }.into()
    }
}

macro_rules! integer_settings {
    ($($ty:ty),+) => {
        $(impl Setting for $ty {
            fn value(self) -> Value {
                i64::from(self).into()
            }
            fn output(self) -> String {
                self.to_string()
            }
        })+
    };
}

integer_settings!(u16, i16, u32);

impl Setting for CaptionColor {
    fn value(self) -> Value {
        self.name().into()
    }
    fn output(self) -> String {
        self.name().into()
    }
}

impl Setting for StereoMode {
    fn value(self) -> Value {
        self.name().into()
    }
    fn output(self) -> String {
        self.name().into()
    }
}

// A single definition supplies TOML, IPC and GUI defaults.
macro_rules! preferences {
    ($($variant:ident ($section:literal, $key:ident : $ty:ty) = $default:expr, $decode:expr;)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct Options { $(pub $key: $ty,)+ }

        impl Default for Options {
            fn default() -> Self { Self { $($key: $default,)+ } }
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Preference { $($variant($ty),)+ }

        impl Preference {
            pub(crate) fn parse(key: &str, arg: &str) -> Result<Self, String> {
                match key {
                    $(concat!($section, ".", stringify!($key)) =>
                        $decode(Input::Command(arg)).map(Self::$variant).map_err(|e| format!("{key}: {e}")),)+
                    _ => Err(format!("unknown preference: {key}")),
                }
            }

            pub(crate) fn request(self) -> String {
                match self {
                    $(Self::$variant(v) => format!(concat!("set ", $section, ".", stringify!($key), " {}"), v.argument()),)+
                }
            }
        }

        impl Options {
            pub fn apply(&mut self, change: Preference) {
                match change { $(Preference::$variant(v) => self.$key = v,)+ }
            }

            pub fn get(&self, key: &str) -> Option<String> {
                match key {
                    $(concat!($section, ".", stringify!($key)) => Some(self.$key.output()),)+
                    _ => None,
                }
            }

            pub(crate) fn read(&mut self, root: &dyn TableLike) -> Result<(), String> {
                $(if let Some(section) = root.get($section) {
                    let t = section.as_table_like().ok_or(concat!("[", $section, "] must be a table"))?;
                    if let Some(v) = t.get(stringify!($key)) {
                        self.$key = $decode(Input::Config(v))
                            .map_err(|e| format!(concat!($section, ".", stringify!($key), ": {}"), e))?;
                    }
                })+
                Ok(())
            }

            pub(crate) fn save(&self, root: &mut dyn TableLike, before: &Self, full: bool) -> Result<(), String> {
                $(if full || self.$key != before.$key {
                    crate::storage::put(root, $section, stringify!($key), self.$key.value())?;
                })+
                Ok(())
            }
        }
    };
}

preferences! {
    VideoThreads("video", threads: u16) = 0, number::<0, 32, _>;
    SampleRate("audio", sample_rate: u32) = 0, sample_rate;
    BufferMs("audio", buffer_ms: u16) = 80, number::<20, 250, _>;
    Balance("audio", balance: i16) = 0, number::<-100, 100, _>;
    Preamp("audio", preamp_db: i16) = 0, number::<-12, 12, _>;
    Bass("audio", bass_db: i16) = 0, number::<-12, 12, _>;
    Mid("audio", mid_db: i16) = 0, number::<-12, 12, _>;
    Treble("audio", treble_db: i16) = 0, number::<-12, 12, _>;
    Stereo("audio", stereo: StereoMode) = StereoMode::Normal, stereo;
    RememberVolume("audio", remember_volume: bool) = true, flag;
    UnmuteOnAdjust("audio", unmute_on_adjust: bool) = true, flag;
    VolumeStep("audio", volume_step: u16) = u16::from(crate::VOLUME_STEP), number::<1, 25, _>;
    SeekSeconds("playback", seek_seconds: u16) = 5, number::<1, 600, _>;
    SpeedStep("playback", speed_step: u16) = 25, number::<1, 100, _>;
    Lines("subtitle", lines: u16) = 2, number::<1, 4, _>;
    Color("subtitle", color: CaptionColor) = CaptionColor::White, color;
    Preview("interface", preview: bool) = true, flag;
    PreviewDelay("interface", preview_delay_ms: u16) = 135, number::<0, 2000, _>;
    HideAfter("interface", hide_after_ms: u16) = 2300, number::<0, 30000, _>;
    FullPath("interface", full_path: bool) = false, flag;
    WindowWidth("interface", window_width: u16) = 0, width;
    IncludePrereleases("updates", include_prereleases: bool) = true, flag;
}
