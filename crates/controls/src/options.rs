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

// TOML input stays typed. Only the command line accepts strings like "on".
enum Input<'a> {
    Config(&'a Item),
    Command(&'a str),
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

fn number<const MIN: i64, const MAX: i64>(input: Input) -> Result<u16, String> {
    match input {
        Input::Config(v) => v.as_integer(),
        Input::Command(s) => s.parse().ok(),
    }
    .filter(|v| (MIN..=MAX).contains(v))
    .and_then(|v| v.try_into().ok())
    .ok_or_else(|| format!("expected an integer in {MIN}..={MAX}"))
}

fn width(input: Input) -> Result<u16, String> {
    match number::<0, 7680>(input)? {
        1..540 => Err("expected 0 (automatic) or 540..=7680".into()),
        w => Ok(w),
    }
}

fn color(input: Input) -> Result<CaptionColor, String> {
    match input {
        Input::Config(v) => v.as_str(),
        Input::Command(s) => Some(s),
    }
    .and_then(|s| match s {
        "white" => Some(CaptionColor::White),
        "amber" => Some(CaptionColor::Amber),
        "mint" => Some(CaptionColor::Mint),
        "blue" => Some(CaptionColor::Blue),
        _ => None,
    })
    .ok_or_else(|| "expected white, amber, mint or blue".into())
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

impl Setting for u16 {
    fn value(self) -> Value {
        i64::from(self).into()
    }
    fn output(self) -> String {
        self.to_string()
    }
}

impl Setting for CaptionColor {
    fn value(self) -> Value {
        self.name().into()
    }
    fn output(self) -> String {
        self.name().into()
    }
}

// Preferences that take effect on the next use, without opening a device or
// changing a track. A single definition supplies TOML, IPC and GUI defaults.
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
    RememberVolume("audio", remember_volume: bool) = true, flag;
    UnmuteOnAdjust("audio", unmute_on_adjust: bool) = true, flag;
    VolumeStep("audio", volume_step: u16) = u16::from(crate::VOLUME_STEP), number::<1, 25>;
    SeekSeconds("playback", seek_seconds: u16) = 5, number::<1, 600>;
    SpeedStep("playback", speed_step: u16) = 25, number::<1, 100>;
    Lines("subtitle", lines: u16) = 2, number::<1, 4>;
    Color("subtitle", color: CaptionColor) = CaptionColor::White, color;
    Preview("interface", preview: bool) = true, flag;
    PreviewDelay("interface", preview_delay_ms: u16) = 135, number::<0, 2000>;
    HideAfter("interface", hide_after_ms: u16) = 2300, number::<0, 30000>;
    FullPath("interface", full_path: bool) = false, flag;
    WindowWidth("interface", window_width: u16) = 0, width;
    IncludePrereleases("updates", include_prereleases: bool) = true, flag;
}
