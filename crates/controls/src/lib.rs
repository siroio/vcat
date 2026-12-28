mod command;
mod config;
#[cfg(windows)]
mod pipe;
mod playlist;

pub use command::{Cli, Command, parse_cli, parse_command};
pub use config::Config;
#[cfg(windows)]
pub use pipe::{send, serve};
pub use playlist::Playlist;

#[cfg(not(windows))]
pub fn send(_: &Command) -> Result<String, String> {
    Err("vcat ctl requires Windows".into())
}

#[cfg(not(windows))]
pub fn serve(_: impl Fn(Command) -> Result<String, String> + Send + 'static) -> Result<(), String> {
    Err("vcat ctl requires Windows".into())
}
