mod audio;
mod frame_index;
mod history;
mod player;
mod plugins;
mod subtitles;
mod ui;
mod video;

use vcat_controls::{Cli, Command, Config, parse_cli, send, try_send};

const HELP: &str = "vcat [FILE | DIRECTORY]
vcat ctl open PATH
vcat ctl play | pause | toggle | prev | next | quit
vcat ctl volume 0..100 | volume-up | volume-down | mute
vcat ctl repeat off | one | all
vcat ctl speed FACTOR        0.25..4.00
vcat ctl speed-up | speed-down
vcat ctl audio-track auto|off|N | audio-next | audio-delay MS
vcat ctl audio-device default|ID | get audio-devices
vcat ctl subtitle auto|off|N | subtitle-next | subtitle-add PATH
vcat ctl subtitle-delay MS | subtitle-size PX
vcat ctl tone-mapping auto|off | native-hdr on|off | hwdec auto|no | cache-limit MIB
vcat ctl autoplay on|off | auto-next on|off | resume on|off | save-settings
vcat ctl settings [playback|video|audio|subtitle|keys|off]
vcat ctl frame-step N        signed number of frames
vcat ctl frame-seek N        exact frame number starting at 1
vcat ctl loop a|b|on|off|toggle|clear | loop START END
vcat ctl mark [NAME] | mark-go N | mark-remove N | mark-prev | mark-next
vcat ctl chapter N | chapter-prev | chapter-next
vcat ctl snapshot [FILE.png] | copy-frame
vcat ctl compare pin|toggle|off|clear|0..100   percent shown on the left
vcat ctl zoom 100..800|in|out|fit | pan X Y    percentages
vcat ctl playlist-select N | playlist-move FROM TO | playlist-remove N
vcat ctl playlist-sort | playlist-reverse | panel list|review|off
vcat ctl seek SECONDS        absolute position
vcat ctl status
vcat ctl plugin NAME
vcat ctl get NAME            file state position duration frame resolution
                             decoder audio cache-bytes cache-hits refills index count
                             volume muted repeat gpu-bytes gpu-budget error
                             speed audio-track audio-tracks audio-delay audio-device hdr tone-mapping native-hdr output
                             subtitle subtitle-tracks subtitle-text subtitle-delay subtitle-size
                             auto-next autoplay resume hwdec cache-limit
                             playlist markers chapters loop-a loop-b loop zoom pan
                             reference reference-frame reference-bytes compare
                             indexing indexed-frames pending-frame prerolls preroll-hits";

fn run() -> Result<(), String> {
    let args = std::env::args_os().skip(1);
    let initial = if args.len() == 0 {
        None
    } else {
        match parse_cli(args)? {
            Cli::Help => {
                println!("{HELP}");
                return Ok(());
            }
            Cli::Ctl(cmd) => {
                let answer = send(&cmd)?;
                if !answer.is_empty() {
                    println!("{answer}");
                }
                return Ok(());
            }
            Cli::Open(path) => {
                if try_send(&Command::Open(path.clone()))?.is_some() {
                    return Ok(());
                }
                Some(path)
            }
        }
    };
    ui::run(initial, Config::load()?);
    Ok(())
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("vcat: {message}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[test]
fn example_configuration_matches_defaults() {
    let cfg: Config = include_str!("../examples/config.toml").parse().unwrap();
    assert_eq!(cfg, Config::default());
}
