mod bindings;
mod command;
mod config;
#[cfg(windows)]
mod pipe;
mod playlist;
mod review;
mod storage;
pub use review::{Dock, LoopAction, Review};
pub use storage::{Marker, Positions};

pub use bindings::{Binding, Device, InputAction};
pub use command::{
    AudioLayout, Cli, Command, Repeat, Track, VOLUME_STEP, parse_cli, parse_command,
};
pub use config::{Config, DEFAULT_PROFILE};
#[cfg(windows)]
pub use pipe::{Listener, send, serve, try_send};
pub use playlist::Playlist;

#[cfg(not(windows))]
pub fn send(_: &Command) -> Result<String, String> {
    Err("vcat ctl requires Windows".into())
}

#[cfg(not(windows))]
pub fn try_send(_: &Command) -> Result<Option<String>, String> {
    Err("vcat ctl requires Windows".into())
}

#[cfg(not(windows))]
pub fn serve(_: impl Fn(Command) -> Result<String, String> + Send + 'static) -> Result<(), String> {
    Err("vcat ctl requires Windows".into())
}
