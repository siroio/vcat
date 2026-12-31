//! The Start menu launcher returns immediately. A shell resolves `vcat` to
//! vcat.com before vcat.exe and waits for the player's actual exit status.
#![cfg_attr(not(console_launcher), windows_subsystem = "windows")]

use std::{
    env,
    io::{self, IsTerminal, Write},
    process,
};

fn run_console(player: &mut process::Command) -> io::Result<process::ExitStatus> {
    // A restricted terminal may prohibit AttachConsole even for a child.
    // Relay short command replies there, never buffer a playback session.
    let mut args = player.get_args();
    let command = match args.next().and_then(|arg| arg.to_str()) {
        Some("ctl" | "--version" | "-V" | "--help" | "-h") => true,
        Some("update") => args.next().is_some(),
        _ => false,
    };
    if command && (io::stdout().is_terminal() || io::stderr().is_terminal()) {
        let output = player.stdin(process::Stdio::inherit()).output()?;
        io::stdout().write_all(&output.stdout)?;
        io::stderr().write_all(&output.stderr)?;
        return Ok(output.status);
    }
    player.status()
}

fn main() -> io::Result<()> {
    let mut player = process::Command::new(env::current_exe()?.with_file_name("vcat.exe"));
    player.args(env::args_os().skip(1));
    if cfg!(console_launcher) {
        process::exit(run_console(&mut player)?.code().unwrap_or(1));
    }
    player.spawn()?;
    Ok(())
}
