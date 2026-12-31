//! The Start menu launcher returns immediately. A shell resolves `vcat` to
//! vcat.com before vcat.exe and waits for the player's actual exit status.
#![cfg_attr(not(console_launcher), windows_subsystem = "windows")]

use std::{env, io, process};

fn main() -> io::Result<()> {
    let mut player = process::Command::new(env::current_exe()?.with_file_name("vcat.exe"));
    player.args(env::args_os().skip(1));
    if cfg!(console_launcher) {
        process::exit(player.status()?.code().unwrap_or(1));
    }
    player.spawn()?;
    Ok(())
}
