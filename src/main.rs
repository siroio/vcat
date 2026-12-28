mod audio;
mod history;
mod player;
mod plugins;
mod ui;
mod video;

use vcat_controls::{Cli, Command, Config, parse_cli, send, try_send};

const HELP: &str = "vcat [FILE | DIRECTORY]
vcat ctl open PATH
vcat ctl play | pause | toggle | prev | next | quit
vcat ctl volume 0..100 | volume-up | volume-down | mute
vcat ctl repeat off | one | all
vcat ctl frame-step N        signed number of frames
vcat ctl seek SECONDS        absolute position
vcat ctl status
vcat ctl plugin NAME
vcat ctl get NAME            file state position duration frame resolution
                             decoder audio cache-bytes cache-hits refills index count
                             volume muted repeat gpu-bytes gpu-budget error";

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
    let defaults = Config::default();
    assert_eq!(cfg.volume, defaults.volume);
    assert_eq!(cfg.frame_limit_mib, defaults.frame_limit_mib);
    assert_eq!(cfg.repeat, defaults.repeat);
    assert!(cfg.hwdec && cfg.auto_next && cfg.autoplay && !cfg.muted);
    assert!(cfg.plugins.is_empty());
    for key in [
        "space", "left", "right", ",", ".", "up", "down", "m", "p", "n", "esc",
    ] {
        assert_eq!(cfg.binding(key), defaults.binding(key));
    }
}
