//! Commands shared by the timeline, keyboard, Lua and the local control pipe.
use crate::command::micros;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dock {
    #[default]
    Off,
    List,
    Review,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopAction {
    A,
    B,
    Clear,
    Toggle,
    On,
    Off,
    Range(i64, i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Review {
    FrameSeek(u64),
    Loop(LoopAction),
    Mark(String),
    GoMark(usize),
    DeleteMark(usize),
    NextMark,
    PrevMark,
    Chapter(usize),
    NextChapter,
    PrevChapter,
    SaveFrame(Option<PathBuf>),
    CopyFrame,
    Pin,
    CompareFile(PathBuf),
    CompareOffset(i16),
    Difference(u8),
    Compare(u8),
    HideComparison,
    ToggleComparison,
    ClearReference,
    Zoom(u16),
    ZoomIn,
    ZoomOut,
    Pan(i16, i16),
    Select(usize),
    Move(usize, usize),
    Remove(usize),
    Reverse,
    Sort,
    Panel(Dock),
}

fn index(s: &str) -> Result<usize, &'static str> {
    s.parse::<usize>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or("indices start at 1")
}
fn pair(s: &str) -> Result<(&str, &str), &'static str> {
    let (a, b) = s.split_once(' ').ok_or("expected two values")?;
    Ok((a, b.trim_start()))
}

impl Review {
    pub(crate) fn parse(name: &str, arg: Option<&str>) -> Result<Self, String> {
        use Review::*;
        Ok(match (name, arg) {
            ("frame-seek", Some(n)) => FrameSeek(index(n)? as u64),
            ("loop", Some(s)) => Loop(match s {
                "a" => LoopAction::A,
                "b" => LoopAction::B,
                "off" => LoopAction::Off,
                "on" => LoopAction::On,
                "toggle" => LoopAction::Toggle,
                "clear" => LoopAction::Clear,
                _ => {
                    let (a, b) = pair(s)?;
                    let a = micros(a).ok_or("invalid loop start")?;
                    let b = micros(b)
                        .filter(|v| *v > a)
                        .ok_or("loop end must be after the start")?;
                    LoopAction::Range(a, b)
                }
            }),
            ("mark", label) => {
                let label = label.unwrap_or("").trim();
                if label.chars().count() > 100 || label.chars().any(char::is_control) {
                    return Err("a marker name must be one line of at most 100 characters".into());
                }
                Mark(label.into())
            }
            ("mark-go", Some(n)) => GoMark(index(n)?),
            ("mark-remove", Some(n)) => DeleteMark(index(n)?),
            ("mark-next", None) => NextMark,
            ("mark-prev", None) => PrevMark,
            ("chapter", Some(n)) => Chapter(index(n)?),
            ("chapter-next", None) => NextChapter,
            ("chapter-prev", None) => PrevChapter,
            ("snapshot", None) => SaveFrame(None),
            ("snapshot", Some(p)) if !p.is_empty() => SaveFrame(Some(p.into())),
            ("copy-frame", None) => CopyFrame,
            ("compare", Some("pin")) => Pin,
            ("compare", Some("diff" | "diff 1")) => Difference(1),
            ("compare", Some("diff 4")) => Difference(4),
            ("compare", Some("diff 16")) => Difference(16),
            ("compare", Some("wipe")) => Compare(50),
            ("compare", Some(arg)) if arg.starts_with("open ") => {
                let path = arg[5..].trim_start();
                if path.is_empty() || path.chars().any(char::is_control) {
                    return Err("compare open expects a video file path".into());
                }
                CompareFile(path.into())
            }
            ("compare", Some(arg)) if arg.starts_with("offset ") => CompareOffset(
                arg[7..].trim().parse().ok().filter(|n| (-1000..=1000).contains(n))
                    .ok_or("comparison offset must be -1000..1000 frames")?
            ),
            ("compare", Some("off")) => HideComparison,
            ("compare", Some("toggle")) => ToggleComparison,
            ("compare", Some("clear")) => ClearReference,
            ("compare", Some(n)) => Compare(
                n.parse::<u8>()
                    .ok()
                    .filter(|n| *n <= 100)
                    .ok_or("compare expects open PATH, offset N, pin, toggle, off, clear, wipe, diff or 0..100")?,
            ),
            ("zoom", Some("in")) => ZoomIn,
            ("zoom", Some("out")) => ZoomOut,
            ("zoom", Some("fit")) => Zoom(100),
            ("zoom", Some(s)) => Zoom(
                s.parse()
                    .ok()
                    .filter(|n| (100..=800).contains(n))
                    .ok_or("zoom must be 100..800 percent")?,
            ),
            ("pan", Some(s)) => {
                let axis = |v: &str| {
                    v.parse::<i16>()
                        .ok()
                        .filter(|n| (-100..=100).contains(n))
                        .ok_or("pan must be -100..100 on each axis")
                };
                let (x, y) = pair(s)?;
                Pan(axis(x)?, axis(y)?)
            }
            ("playlist-select", Some(s)) => Select(index(s)?),
            ("playlist-move", Some(s)) => {
                let (a, b) = pair(s)?;
                Move(index(a)?, index(b)?)
            }
            ("playlist-remove", Some(s)) => Remove(index(s)?),
            ("playlist-reverse", None) => Reverse,
            ("playlist-sort", None) => Sort,
            ("panel", Some("off")) => Panel(Dock::Off),
            ("panel", Some("list")) => Panel(Dock::List),
            ("panel", Some("review")) => Panel(Dock::Review),
            _ => return Err(format!("invalid command or arguments: {name}")),
        })
    }

    pub(crate) fn request(&self) -> Result<String, String> {
        use Review::*;
        Ok(match self {
            FrameSeek(n) => format!("frame-seek {n}"),
            Loop(a) => match a {
                LoopAction::A => "loop a".into(),
                LoopAction::B => "loop b".into(),
                LoopAction::Clear => "loop clear".into(),
                LoopAction::On => "loop on".into(),
                LoopAction::Off => "loop off".into(),
                LoopAction::Toggle => "loop toggle".into(),
                LoopAction::Range(a, b) => format!(
                    "loop {}.{:06} {}.{:06}",
                    a / 1_000_000,
                    a % 1_000_000,
                    b / 1_000_000,
                    b % 1_000_000
                ),
            },
            Mark(s) if s.is_empty() => "mark".into(),
            Mark(s) => format!("mark {s}"),
            GoMark(n) => format!("mark-go {n}"),
            DeleteMark(n) => format!("mark-remove {n}"),
            NextMark => "mark-next".into(),
            PrevMark => "mark-prev".into(),
            Chapter(n) => format!("chapter {n}"),
            NextChapter => "chapter-next".into(),
            PrevChapter => "chapter-prev".into(),
            SaveFrame(None) => "snapshot".into(),
            SaveFrame(Some(p)) => {
                let path = std::path::absolute(p).map_err(|e| e.to_string())?;
                format!("snapshot {}", path.to_str().ok_or("invalid Unicode path")?)
            }
            CopyFrame => "copy-frame".into(),
            Pin => "compare pin".into(),
            CompareFile(p) => {
                let path = std::path::absolute(p).map_err(|e| e.to_string())?;
                format!(
                    "compare open {}",
                    path.to_str().ok_or("invalid Unicode path")?
                )
            }
            CompareOffset(n) => format!("compare offset {n}"),
            Difference(1) => "compare diff".into(),
            Difference(gain) => format!("compare diff {gain}"),
            Compare(n) => format!("compare {n}"),
            HideComparison => "compare off".into(),
            ToggleComparison => "compare toggle".into(),
            ClearReference => "compare clear".into(),
            Zoom(n) => format!("zoom {n}"),
            ZoomIn => "zoom in".into(),
            ZoomOut => "zoom out".into(),
            Pan(x, y) => format!("pan {x} {y}"),
            Select(n) => format!("playlist-select {n}"),
            Move(a, b) => format!("playlist-move {a} {b}"),
            Remove(n) => format!("playlist-remove {n}"),
            Reverse => "playlist-reverse".into(),
            Sort => "playlist-sort".into(),
            Panel(Dock::Off) => "panel off".into(),
            Panel(Dock::List) => "panel list".into(),
            Panel(Dock::Review) => "panel review".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{Cli, parse_cli, parse_command};
    #[test]
    fn review_commands_round_trip() {
        for s in [
            "frame-seek 1",
            "loop 1.123456 2",
            "loop a",
            "loop b",
            "loop toggle",
            "loop on",
            "loop off",
            "loop clear",
            "mark",
            "mark このカット 2",
            "mark-go 3",
            "mark-remove 3",
            "mark-next",
            "mark-prev",
            "chapter 4",
            "chapter-next",
            "chapter-prev",
            "snapshot",
            #[cfg(windows)]
            r"snapshot C:\出力 1\試写.png",
            #[cfg(unix)]
            "snapshot /tmp/出力 1/試写.png",
            "copy-frame",
            "zoom in",
            "compare pin",
            "compare diff",
            "compare diff 4",
            "compare diff 16",
            "compare wipe",
            "compare offset -12",
            #[cfg(windows)]
            r"compare open C:\比較\別の テイク.mkv",
            #[cfg(unix)]
            "compare open /tmp/比較/別の テイク.mkv",
            "compare off",
            "compare toggle",
            "compare clear",
            "compare 0",
            "compare 57",
            "compare 100",
            "zoom out",
            "zoom fit",
            "zoom 235",
            "pan -100 35",
            "playlist-select 1",
            "playlist-move 2 4",
            "playlist-remove 5",
            "playlist-sort",
            "playlist-reverse",
            "panel list",
            "panel off",
            "panel review",
        ] {
            let command = parse_command(s).unwrap();
            assert_eq!(
                parse_command(&command.request().unwrap()).unwrap(),
                command,
                "{s}"
            );
        }
        for args in [
            ["loop", "0.500", "1.250"],
            ["compare", "open", r"C:\比較\別の テイク.mkv"],
            ["compare", "offset", "+3"],
            ["compare", "diff", "16"],
            ["pan", "-20", "40"],
            ["playlist-move", "2", "3"],
        ] {
            let parsed = parse_cli(std::iter::once("ctl").chain(args).map(Into::into)).unwrap();
            assert_eq!(parsed, Cli::Ctl(parse_command(&args.join(" ")).unwrap()));
        }
    }
    #[test]
    fn review_bounds_and_invalid_requests() {
        for s in [
            "frame-seek 0",
            "compare -1",
            "compare diff 0",
            "compare diff 5",
            "compare open ",
            "compare offset -1001",
            "compare offset 1001",
            "compare 101",
            "compare",
            "frame-seek -1",
            "loop -1 0",
            "loop 0 0",
            "loop 2 1",
            "loop a 1",
            "mark-go 0",
            "zoom 99",
            "zoom 801",
            "pan 5",
            "pan 0 101",
            "playlist-remove 0",
            "playlist-move 1 0",
            "chapter 0",
            "mark a\nb",
        ] {
            assert!(parse_command(s).is_err(), "{s}");
        }
    }
}
