mod bindings;
mod command;
mod config;
mod options;
#[cfg(windows)]
mod pipe;
mod playlist;
mod review;
#[cfg(unix)]
mod socket;
mod storage;
mod wire;
pub use review::{Dock, LoopAction, Review};
pub use storage::{Marker, Positions};

pub use bindings::{Binding, Device, InputAction};
pub use command::{
    AudioLayout, Cli, Command, Repeat, Track, VOLUME_STEP, decoder_key, parse_cli, parse_command,
    plugin_name,
};
pub use config::{Config, DEFAULT_PROFILE, PluginValue};
pub use options::{CaptionColor, Options, Preference, StereoMode};
#[cfg(windows)]
pub use pipe::{Listener, send, serve, try_send};
pub use playlist::Playlist;

#[cfg(unix)]
pub use socket::{Listener, send, serve, try_send};
