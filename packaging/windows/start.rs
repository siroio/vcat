//! Start menu entry point. Leave vcat.exe as a console application so shells
//! wait for commands and can read stdout, stderr and the exit status.
#![windows_subsystem = "windows"]

use std::{env, io, os::windows::process::CommandExt, process::Command};

fn main() -> io::Result<()> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    Command::new(env::current_exe()?.with_file_name("vcat.exe"))
        .args(env::args_os().skip(1))
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    Ok(())
}
