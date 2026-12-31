#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

// A detached player can outlive the editor that reads its stderr.
// A broken diagnostic stream must not terminate the playback worker.
macro_rules! diagnostic {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr().lock(), $($arg)*);
    }};
}

mod audio;
mod decoders;
mod frame_index;
mod history;
mod player;
mod plugins;
mod subtitles;
mod ui;
mod update;
mod video;

use vcat_controls::{Cli, Command, Config, Listener, Review, parse_cli, send};

const HELP: &str = "vcat [FILE | DIRECTORY]
vcat --version
vcat update --check | --download
vcat ctl open PATH
vcat ctl play | pause | toggle | prev | next | quit
vcat ctl volume 0..100 | volume-up | volume-down | mute
vcat ctl repeat off | one | all
vcat ctl speed FACTOR        0.25..4.00
vcat ctl speed-up | speed-down
vcat ctl audio-track auto|off|N | audio-next | audio-delay MS
vcat ctl audio-device default|ID | get audio-devices
vcat ctl audio-layout stereo|5.1|7.1|native
vcat ctl get decoders        list per-codec settings and available choices
vcat ctl set video.decoders.CODEC auto|cpu|gpu|NAME
vcat ctl set audio.decoders.CODEC auto|NAME
vcat ctl set video.threads N | set audio.sample_rate HZ | set audio.buffer_ms MS
vcat ctl set audio.stereo normal|swap|mono|left|right | set audio.balance -100..100
vcat ctl set audio.preamp_db -12..12   also bass_db, mid_db, treble_db
vcat ctl subtitle auto|off|N | subtitle-next | subtitle-add PATH
vcat ctl subtitle-delay MS | subtitle-size PX
vcat ctl tone-mapping auto|off | native-hdr on|off | hwdec auto|no | cache-limit MIB
vcat ctl rewind on|off       start or stop continuous reverse stepping
vcat ctl backstep-rate FPS   reverse stepping rate (1..1000)
vcat ctl autoplay on|off | auto-next on|off | resume on|off | save-settings
vcat ctl settings [playback|video|decoders|audio|mixer|subtitle|keys|profiles|plugins|updates|interface|off]
vcat ctl set SECTION.KEY VALUE | get SECTION.KEY
vcat ctl step-rate FPS | seek-forward | seek-backward
vcat ctl bind KEY COMMAND | unbind KEY
vcat ctl mouse-bind BUTTON COMMAND | mouse-unbind BUTTON
vcat ctl profile NAME | profile-save NAME | profile-delete NAME
vcat ctl frame-step N        signed number of frames
vcat ctl frame-seek N        exact frame number starting at 1
vcat ctl loop a|b|on|off|toggle|clear | loop START END
vcat ctl mark [NAME] | mark-go N | mark-remove N | mark-prev | mark-next
vcat ctl chapter N | chapter-prev | chapter-next
vcat ctl snapshot [FILE.png] | copy-frame
vcat ctl compare pin|toggle|off|clear|0..100   percent shown on the left
vcat ctl compare open FILE | compare offset N  signed reference frames
vcat ctl compare diff [1|4|16]
vcat ctl compare wipe
vcat ctl zoom 100..800|in|out|fit | pan X Y    percentages
vcat ctl playlist-select N | playlist-move FROM TO | playlist-remove N
vcat ctl playlist-sort | playlist-reverse | panel list|review|off
vcat ctl seek SECONDS        absolute position
vcat ctl status | activate
vcat ctl plugin NAME [TEXT] | plugins reload | get plugins | get plugin-commands
vcat ctl plugins enable NAME | plugins disable NAME
vcat ctl plugins set NAME KEY VALUE | plugins reset NAME KEY
vcat ctl get NAME            file state position duration frame resolution
                             decoder audio cache-bytes cache-hits refills index count
                             volume muted repeat gpu-bytes gpu-budget presented skipped error
                             video-codec video-decoder video-threads audio-codec audio-decoder
                             audio-backend audio-layout audio-channels audio-rate
                             speed audio-track audio-tracks audio-delay audio-device hdr tone-mapping native-hdr output
                             subtitle subtitle-tracks subtitle-text subtitle-delay subtitle-size
                             auto-next autoplay resume hwdec cache-limit step-rate backstep-rate rewinding
                             profile profiles keybinds mouse
                             playlist markers chapters loop-a loop-b loop zoom pan
                             reference reference-frame reference-bytes compare
                             compare-file compare-offset compare-mode compare-gain
                             indexing indexed-frames pending-frame prerolls preroll-hits";

/// The local pipe has a single listener. Keep it available to other clients
/// while the index is built, but make a successful CLI jump safe to chain
/// with a subsequent capture or edit.
fn control(cmd: &Command) -> Result<String, String> {
    let answer = send(cmd)?;
    if answer != "indexing" {
        return Ok(answer);
    }
    let target = match cmd {
        Command::Review(Review::FrameSeek(n)) => Some(n.to_string()),
        Command::Get(key) if key == "frame" => None,
        _ => return Ok(answer),
    };
    let get = |key: &str| send(&Command::Get(key.into()));
    let mut delay = 8;
    let mut indexed = String::new();
    let mut advanced = std::time::Instant::now();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(delay));
        delay = (delay * 2).min(160);
        // A large file may legitimately take minutes. Only time out if the
        // index makes no progress, without occupying the pipe while waiting.
        if advanced.elapsed() >= std::time::Duration::from_secs(30) {
            let next = get("indexed-frames")?;
            if next == indexed {
                return Err("frame index stopped making progress".into());
            }
            indexed = next;
            advanced = std::time::Instant::now();
        }
        if let Some(expected) = target.as_deref() {
            let pending = get("pending-frame")?;
            if pending == expected {
                continue;
            }
            let err = get("error")?;
            if !err.is_empty() {
                return Err(err);
            }
            if pending == "0" && get("frame")? == expected {
                return Ok(String::new());
            }
            return Err("frame seek was superseded".into());
        }
        if get("indexing")? == "false" {
            let error = get("error")?;
            if !error.is_empty() {
                return Err(error);
            }
            let frame = get("frame")?;
            if frame != "indexing" {
                return Ok(frame);
            }
        }
    }
}

#[cfg(windows)]
fn attach_terminal() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // Never allocate a console. Reuse the caller's terminal for CLI output.
    // Editors can pass redirected stdio even when the parent has no console.
    let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

fn print_reply(value: impl std::fmt::Display) -> Result<(), String> {
    use std::io::Write;
    match writeln!(std::io::stdout().lock(), "{value}") {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

fn run() -> Result<(), String> {
    let args = std::env::args_os().skip(1);
    let initial = if args.len() == 0 {
        None
    } else {
        let cli = parse_cli(args)?;
        #[cfg(windows)]
        if !matches!(cli, Cli::Open(_)) {
            attach_terminal();
        }
        match cli {
            Cli::Version => return print_reply(concat!("vcat ", env!("CARGO_PKG_VERSION"))),
            Cli::Help => return print_reply(HELP),
            Cli::Ctl(cmd) => {
                let answer = control(&cmd)?;
                return if answer.is_empty() {
                    Ok(())
                } else {
                    print_reply(answer)
                };
            }
            Cli::Open(path) => Some(path),
            Cli::Update { download } => return print_reply(update::cli(download)?),
        }
    };

    // Elect the owner before GPUI starts, even for an empty window. Two
    // simultaneous file launches must never create two independent players.
    let name = std::env::var_os("VCAT_INSTANCE");
    let Some(listener) = Listener::reserve(name.as_deref())? else {
        send(&initial.map_or(Command::Activate, Command::Open))?;
        return Ok(());
    };
    ui::run(initial, Config::load()?, listener)
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            #[cfg(windows)]
            attach_terminal();
            diagnostic!("vcat: {message}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[test]
fn example_configuration_matches_defaults() {
    let cfg: Config = include_str!("../examples/config.toml").parse().unwrap();
    assert_eq!(cfg, Config::default());
}
