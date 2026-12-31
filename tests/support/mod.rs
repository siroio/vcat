use std::{env, ffi::OsStr, path::PathBuf, process::Command};

fn helper(program: impl AsRef<OsStr>) -> Command {
    let cmd = Command::new(program);
    #[cfg(windows)]
    let cmd = {
        use std::os::windows::process::CommandExt;
        let mut cmd = cmd;
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
        cmd
    };
    cmd
}

pub fn ffmpeg() -> Command {
    let name = format!("ffmpeg{}", env::consts::EXE_SUFFIX);
    helper(
        env::var_os("FFMPEG_DIR")
            .map(|dir| PathBuf::from(dir).join("bin").join(&name))
            .unwrap_or_else(|| name.into()),
    )
}

pub fn player() -> Command {
    helper(env!("CARGO_BIN_EXE_vcat"))
}
