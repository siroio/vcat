mod preferences;
mod preview;
mod recovery;
mod review;
mod rewind;
#[cfg(test)]
mod startup_tests;
mod streams;
#[cfg(test)]
mod tests;
use crate::{
    audio::ComApartment, history::available_history, plugins::Plugins, subtitles::Subtitles,
    video::Movie,
};
use preview::Preview;
use recovery::Recovery;
pub use review::ReviewInfo;
use review::ReviewState;
use rewind::Rewind;
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use vcat_controls::{Command, Config, Dock, Playlist, Positions, Track};
use vcat_render::{MemoryBudget, Presenter};

#[derive(Clone, Default, PartialEq)]
pub struct Snapshot {
    pub file: String,
    pub playing: bool,
    pub rewinding: bool,
    pub position: i64,
    pub duration: i64,
    pub frame: Option<u64>,
    pub size: (u32, u32),
    pub display_aspect: f32,
    pub index: usize,
    pub count: usize,
    pub skipped: usize,
    pub playlist: Option<Playlist>,
    pub dock: Dock,
    pub review: Arc<ReviewInfo>,
    pub compare_file: Option<Arc<std::path::Path>>,
    pub compare_offset: i16,
    pub indexing: bool,
    pub indexed: u64,
    pub pending_frame: Option<u64>,
    pub notice: (u64, Arc<str>),
    pub prerolls: usize,
    pub preroll_hits: usize,
    pub hardware: bool,
    pub video_codec: &'static str,
    pub video_decoder: &'static str,
    pub video_threads: u16,
    pub audio_codec: &'static str,
    pub audio_decoder: &'static str,
    pub audio: bool,
    pub audio_format: (usize, u32),
    pub peaks: [f32; 2],
    pub settings: Option<Arc<Config>>,
    pub scripts: Option<Arc<crate::plugins::Scripts>>,
    pub dirty: bool,
    pub saved: bool,
    pub panel_request: (u64, Option<usize>),
    pub activation: u64,
    pub hdr: &'static str,
    pub native_hdr_active: bool,
    pub audio_track: usize,
    pub audio_labels: Arc<[String]>,
    pub subtitle: usize,
    pub subtitle_overlay: bool,
    pub sub_labels: Arc<[String]>,
    pub caption: String,
    pub volume: u8,
    pub muted: bool,
    pub repeat: vcat_controls::Repeat,
    pub cache: usize,
    pub hits: usize,
    pub refills: usize,
    pub gpu: Option<MemoryBudget>,
    pub error: String,
    pub quit: bool,
}

impl Snapshot {
    fn get(&self, key: &str) -> Result<String, String> {
        let cfg = self.settings.as_deref().ok_or("player initializing")?;
        let labels = |values: &[String]| {
            values
                .iter()
                .enumerate()
                .map(|(i, s)| format!("{}\t{}", i + 1, s.replace(['\n', '\r', '\t'], " ")))
                .collect::<Vec<_>>()
                .join("\n")
        };
        Ok(match key {
            "profile" => cfg.profile.clone(),
            "profiles" => cfg.profiles.join("\n"),
            "plugins" => cfg.plugins.join("\n"),
            "keybinds" | "mouse" => {
                let device = if key == "mouse" {
                    vcat_controls::Device::Mouse
                } else {
                    vcat_controls::Device::Keyboard
                };
                cfg.inputs(device)
                    .map(|(key, binding)| format!("{key}\t{}", binding.text))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
            "speed" => format!("{:.2}", f64::from(cfg.speed) / 100.),
            "decoders" => crate::decoders::listing(),
            "video-codec" => self.video_codec.into(),
            "video-decoder" => self.video_decoder.into(),
            "video-threads" => self.video_threads.to_string(),
            "audio-codec" => self.audio_codec.into(),
            "audio-decoder" => self.audio_decoder.into(),
            "audio-backend" => if self.audio {
                crate::decoders::AUDIO_BACKEND
            } else {
                "off"
            }
            .into(),
            "audio-track" => self.audio_track.to_string(),
            "audio-tracks" => labels(&self.audio_labels),
            "skipped" => self.skipped.to_string(),
            "audio-layout" => cfg.audio_layout.name().into(),
            "audio-channels" => self.audio_format.0.to_string(),
            "audio-rate" => self.audio_format.1.to_string(),
            "audio-device" => cfg.audio_device.as_deref().unwrap_or("default").to_owned(),
            "audio-delay" => cfg.audio_delay.to_string(),
            "subtitle" => self.subtitle.to_string(),
            "subtitle-tracks" => labels(&self.sub_labels),
            "subtitle-text" => self.caption.clone(),
            "subtitle-delay" => cfg.subtitle_delay.to_string(),
            "subtitle-size" => cfg.subtitle_size.to_string(),
            "hdr" => self.hdr.to_string(),
            "tone-mapping" => if cfg.tone_mapping { "auto" } else { "off" }.into(),
            "native-hdr" => cfg.native_hdr.to_string(),
            "output" => if self.native_hdr_active {
                if cfg!(target_os = "macos") {
                    "edr"
                } else {
                    "hdr10"
                }
            } else {
                "sdr"
            }
            .into(),
            "hwdec" => if cfg.hwdec { "auto" } else { "no" }.into(),
            "resume" => cfg.resume.to_string(),
            "auto-next" => cfg.auto_next.to_string(),
            "autoplay" => cfg.autoplay.to_string(),
            "cache-limit" => cfg.frame_limit_mib.to_string(),
            "backstep-rate" => cfg.backstep_rate.to_string(),
            "step-rate" => cfg.step_rate.to_string(),
            "rewinding" => self.rewinding.to_string(),
            "file" => self.file.clone(),
            "state" => if self.file.is_empty() {
                "idle"
            } else if self.playing {
                "playing"
            } else {
                "paused"
            }
            .into(),
            "frame" => self
                .frame
                .ok_or("frame number unknown after a seek")?
                .to_string(),
            "position" => format!("{:.6}", self.position as f64 / 1e6),
            "duration" => format!("{:.6}", self.duration as f64 / 1e6),
            "resolution" => format!("{}x{}", self.size.0, self.size.1),
            "decoder" => if self.hardware {
                #[cfg(windows)]
                {
                    "d3d11va"
                }
                #[cfg(target_os = "macos")]
                {
                    "videotoolbox"
                }
            } else {
                "cpu"
            }
            .into(),
            "audio" => self.audio.to_string(),
            "volume" => self.volume.to_string(),
            "muted" => self.muted.to_string(),
            "repeat" => self.repeat.to_string(),
            "cache-bytes" => self.cache.to_string(),
            "gpu-bytes" => self
                .gpu
                .ok_or("GPU usage unavailable")?
                .usage_bytes
                .to_string(),
            "gpu-budget" => self
                .gpu
                .ok_or("GPU budget unavailable")?
                .budget_bytes
                .to_string(),
            "cache-hits" => self.hits.to_string(),
            "prerolls" => self.prerolls.to_string(),
            "preroll-hits" => self.preroll_hits.to_string(),
            "indexing" => self.indexing.to_string(),
            "indexed-frames" => self.indexed.to_string(),
            "pending-frame" => self.pending_frame.unwrap_or_default().to_string(),
            "loop-a" => self.review.span.a.map(seconds).unwrap_or_default(),
            "loop-b" => self.review.span.b.map(seconds).unwrap_or_default(),
            "loop" => self.review.span.active.to_string(),
            "zoom" => self.review.zoom.to_string(),
            "compare-file" => self
                .compare_file
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            "compare-offset" => self.compare_offset.to_string(),
            "compare-gain" => self
                .review
                .reference
                .filter(|r| r.visible && !self.native_hdr_active)
                .and_then(|r| r.difference_gain)
                .unwrap_or(0)
                .to_string(),
            "compare-mode" => self
                .review
                .reference
                .filter(|r| r.visible && !self.native_hdr_active)
                .map_or("off", |r| {
                    if r.difference_gain.is_some() {
                        "diff"
                    } else {
                        "wipe"
                    }
                })
                .into(),
            "reference" => self
                .review
                .reference
                .map(|r| seconds(r.us))
                .unwrap_or_default(),
            "reference-frame" => self
                .review
                .reference
                .and_then(|r| r.number)
                .map(|n| n.to_string())
                .unwrap_or_default(),
            "reference-bytes" => self.review.reference.map_or(0, |r| r.bytes).to_string(),
            "compare" => self
                .review
                .reference
                .filter(|r| r.visible && !self.native_hdr_active)
                .map_or_else(
                    || "off".to_owned(),
                    |r| {
                        if r.difference_gain.is_some() {
                            "diff".into()
                        } else {
                            r.split.to_string()
                        }
                    },
                ),
            "pan" => format!("{} {}", self.review.x, self.review.y),
            "markers" => self
                .review
                .markers
                .iter()
                .enumerate()
                .map(|(i, m)| format!("{}\t{}\t{}", i + 1, seconds(m.time), m.label))
                .collect::<Vec<_>>()
                .join("\n"),
            "chapters" => self
                .review
                .chapters
                .iter()
                .enumerate()
                .map(|(i, (time, label))| {
                    format!(
                        "{}\t{}\t{}",
                        i + 1,
                        seconds(*time),
                        label.replace(['\n', '\r', '\t'], " ")
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"),
            "playlist" => self
                .playlist
                .as_ref()
                .map(|list| {
                    list.entries()
                        .iter()
                        .enumerate()
                        .map(|(i, p)| format!("{}\t{}", i + 1, p.display()))
                        .collect::<Vec<_>>()
                        .join("\n")
                })
                .unwrap_or_default(),
            "refills" => self.refills.to_string(),
            "index" => self.index.to_string(),
            "count" => self.count.to_string(),
            "error" => self.error.clone(),
            _ => cfg
                .options
                .get(key)
                .or_else(|| {
                    vcat_controls::decoder_key(key)
                        .map(|(audio, codec)| cfg.decoder(audio, codec).to_owned())
                })
                .ok_or_else(|| format!("no such property: {key}"))?,
        })
    }
    fn status(&self) -> String {
        [
            "state",
            "profile",
            "file",
            "index",
            "count",
            "position",
            "duration",
            "frame",
            "pending-frame",
            "indexing",
            "indexed-frames",
            "loop",
            "loop-a",
            "loop-b",
            "zoom",
            "reference",
            "reference-frame",
            "reference-bytes",
            "compare",
            "compare-file",
            "compare-offset",
            "compare-mode",
            "compare-gain",
            "pan",
            "resolution",
            "decoder",
            "video-codec",
            "video-decoder",
            "video-threads",
            "audio",
            "audio-codec",
            "audio-decoder",
            "audio-backend",
            "speed",
            "audio-track",
            "audio-device",
            "audio-layout",
            "audio-channels",
            "audio-rate",
            "audio-delay",
            "subtitle",
            "subtitle-delay",
            "subtitle-size",
            "hdr",
            "tone-mapping",
            "native-hdr",
            "output",
            "resume",
            "auto-next",
            "autoplay",
            "cache-limit",
            "backstep-rate",
            "step-rate",
            "rewinding",
            "hwdec",
            "volume",
            "muted",
            "repeat",
            "cache-bytes",
            "skipped",
            "cache-hits",
            "refills",
            "prerolls",
            "preroll-hits",
            "gpu-bytes",
            "gpu-budget",
            "error",
        ]
        .into_iter()
        .map(|key| format!("{key}={}", self.get(key).unwrap_or_else(|_| "?".into())))
        .collect::<Vec<_>>()
        .join("\n")
    }
}

fn seconds(us: i64) -> String {
    format!("{}.{:06}", us / 1_000_000, us % 1_000_000)
}
type Answer = Result<String, String>;
enum Action {
    #[cfg(test)]
    RecreateVideo,
    #[cfg(test)]
    InvalidateAudio,
    Command(Command, Option<Sender<Answer>>),
    #[cfg(test)]
    ObserveRewind(Sender<tests::Presentation>),
    FrameNumbers(bool),
    Preview(Option<(i64, f32)>),
    Resize(i32, u32, u32),
}

pub struct Handle {
    tx: Sender<Action>,
    view: Arc<Mutex<Snapshot>>,
    last_step: Option<Receiver<Answer>>,
}

type VideoRect = (i32, u32, u32);

pub struct PendingHandle {
    handle: Handle,
    window: Sender<WindowStage>,
}

enum WindowStage {
    GraphicsReady,
    Created(isize, Option<VideoRect>),
}

enum Parent {
    Waiting(Receiver<WindowStage>),
    Attached(isize),
}

impl Parent {
    // A slow probe may finish after both messages are queued. Consume the
    // initial rectangle only once, when the native window is ready.
    fn receive(&mut self, rect: &mut Option<VideoRect>) -> Result<(), String> {
        if let Self::Waiting(rx) = self
            && let WindowStage::Created(host, initial) =
                rx.recv().map_err(|_| "window creation cancelled")?
        {
            *rect = initial;
            *self = Self::Attached(host);
        }
        Ok(())
    }

    fn wait(&mut self, rect: &mut Option<VideoRect>) -> Result<isize, String> {
        loop {
            match self {
                Self::Attached(host) => return Ok(*host),
                Self::Waiting(_) => self.receive(rect)?,
            }
        }
    }
}

impl Handle {
    fn listen(
        listener: vcat_controls::Listener,
        commands: Sender<Action>,
    ) -> Result<impl FnOnce() + Send, String> {
        listener.serve(move |cmd| {
            // Keep endpoint discovery off the playback thread.
            if matches!(&cmd, Command::Get(key) if key == "audio-devices") {
                return crate::audio::output_devices().map(|devices| {
                    devices
                        .iter()
                        .map(|(id, name)| format!("{id}\t{name}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                });
            }
            let (reply, recv) = mpsc::channel();
            commands
                .send(Action::Command(cmd, Some(reply)))
                .map_err(|_| "closed")?;
            recv.recv_timeout(Duration::from_secs(10))
                .map_err(|_| "no playback response")?
        })
    }

    /// Start the playback thread before GPUI creates the main window. The
    /// worker owns the GPU and decoder throughout, including during startup.
    pub fn start(
        config: Config,
        initial: Option<PathBuf>,
        listener: vcat_controls::Listener,
    ) -> Result<PendingHandle, String> {
        let (window, parent) = mpsc::channel();
        let (tx, rx) = mpsc::channel();
        let stop_listening = Self::listen(listener, tx.clone())?;
        let view = Arc::new(Mutex::new(Snapshot::default()));
        let shared = view.clone();
        thread::spawn(move || {
            let apartment = ComApartment::open();
            let plugins = Plugins::load(&config);
            let config = Arc::new(config);
            let mut player = Player {
                movie: None,
                rewind: None,
                #[cfg(test)]
                observer: None,
                recovery: Recovery::default(),
                skipped: 0,
                dock: Dock::Off,
                frame_numbers: false,
                review: ReviewState::default(),
                preview: Preview::default(),
                notice: Default::default(),
                playlist: None,
                parent: Parent::Waiting(parent),
                display: None,
                video_rect: None,
                baseline: config.clone(),
                config,
                positions: Positions::new(),
                subtitles: Subtitles::default(),
                sub_labels: Arc::default(),
                caption: String::new(),
                saved: false,
                panel_request: Default::default(),
                activation: 0,
                plugins,
                gpu: None,
                view: shared,
                has_com: apartment.is_some(),
                last_error: String::new(),
                scanning: None,
            };
            if let Some(path) = initial {
                player.dispatch(Command::Open(path), None);
            }
            // Idle and failed opens may not have needed the window yet.
            if player.parent.wait(&mut player.video_rect).is_ok() {
                player.run(rx);
            }
            // A window close does not send a pipe command. Release the name
            // after the final checkpoint, before tearing down media and GPU.
            stop_listening();
        });
        Ok(PendingHandle {
            window,
            handle: Self {
                tx,
                view,
                last_step: None,
            },
        })
    }

    pub fn request_quit(&self) -> bool {
        self.tx.send(Action::Command(Command::Quit, None)).is_ok()
    }
    pub fn on_close(&self) -> impl Fn() -> bool + use<> {
        let tx = self.tx.clone();
        move || tx.send(Action::Command(Command::Quit, None)).is_err()
    }
    pub fn rewind(&self, down: bool) {
        self.command(Command::Rewind(down));
    }
    pub fn command(&self, cmd: Command) {
        let _ = self.tx.send(Action::Command(cmd, None));
    }
    pub fn preview(&self, position: Option<(i64, f32)>) {
        let _ = self.tx.send(Action::Preview(position));
    }
    pub fn frame_numbers(&self, enabled: bool) {
        let _ = self.tx.send(Action::FrameNumbers(enabled));
    }
    /// Keep deliberate presses in order, but do not queue key repeats
    /// behind a slow reverse seek.
    pub fn step(&mut self, n: i32, held: bool) {
        if held
            && self
                .last_step
                .as_ref()
                .is_some_and(|rx| matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)))
        {
            return;
        }
        let (reply, rx) = mpsc::channel();
        self.last_step = Some(rx);
        let _ = self.tx.send(Action::Command(Command::Step(n), Some(reply)));
    }
    pub fn resize(&self, top: i32, w: u32, h: u32) {
        let _ = self.tx.send(Action::Resize(top, w, h));
    }
    pub fn snapshot(&self) -> Snapshot {
        self.view.lock().unwrap().clone()
    }
}

impl PendingHandle {
    #[cfg(target_os = "macos")]
    pub fn external_commands(&self) -> impl Fn(Command) + Clone + use<> {
        let tx = self.handle.tx.clone();
        move |cmd| {
            let _ = tx.send(Action::Command(cmd, None));
        }
    }

    /// GPUI has initialized its graphics device. Overlap the video device and
    /// first decode with window creation, without racing the two devices.
    pub fn graphics_ready(&self) {
        let _ = self.window.send(WindowStage::GraphicsReady);
    }

    pub fn attach(self, host: isize, rect: Option<VideoRect>) -> Handle {
        // A failed GPUI open drops the sender instead and releases the worker.
        let _ = self.window.send(WindowStage::Created(host, rect));
        self.handle
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.command(Command::Quit);
    }
}

struct Player {
    rewind: Option<Rewind>,
    #[cfg(test)]
    observer: Option<Sender<tests::Presentation>>,
    dock: Dock,
    frame_numbers: bool,
    review: ReviewState,
    preview: Preview,
    notice: (u64, Arc<str>),
    movie: Option<Movie>,
    playlist: Option<Playlist>,
    scanning: Option<Receiver<Result<Playlist, String>>>,
    parent: Parent,
    display: Option<Presenter>,
    video_rect: Option<VideoRect>,
    recovery: Recovery,
    skipped: usize,
    plugins: Plugins,
    gpu: Option<MemoryBudget>,
    config: Arc<Config>,
    baseline: Arc<Config>,
    positions: Positions,
    subtitles: Subtitles,
    sub_labels: Arc<[String]>,
    caption: String,
    saved: bool,
    panel_request: (u64, Option<usize>),
    activation: u64,
    view: Arc<Mutex<Snapshot>>,
    has_com: bool,
    last_error: String,
}

impl Player {
    fn snapshot(&self) -> Snapshot {
        let mut snapshot = Snapshot {
            error: self.last_error.clone(),
            rewinding: self.rewind.is_some(),
            skipped: self.skipped,
            gpu: self.gpu,
            volume: self.config.volume,
            muted: self.config.muted,
            repeat: self.config.repeat,
            settings: Some(self.config.clone()),
            scripts: self.plugins.scripts.clone(),
            dirty: self.config != self.baseline,
            playlist: self.playlist.clone(),
            dock: self.dock,
            review: self.review.info.clone(),
            pending_frame: self.review.pending,
            indexing: self.review.map.target.is_some(),
            indexed: self.review.map.len(),
            notice: self.notice.clone(),
            saved: self.saved,
            panel_request: self.panel_request,
            activation: self.activation,
            subtitle: self.subtitles.index(),
            subtitle_overlay: self.subtitles.overlay_active(),
            sub_labels: self.sub_labels.clone(),
            caption: self.caption.clone(),
            hdr: "none",
            native_hdr_active: self
                .display
                .as_ref()
                .is_some_and(Presenter::native_hdr_active),
            ..Default::default()
        };
        if let Some(list) = &self.playlist {
            snapshot.index = list.index() + 1;
            snapshot.count = list.len();
            snapshot.file = list.current().to_string_lossy().into_owned();
        }
        if let Some(movie) = &self.movie {
            if let Some(other) = &movie.companion {
                snapshot.compare_file = Some(other.path.clone());
                snapshot.compare_offset = other.offset;
            }
            snapshot.playing = movie.playing();
            snapshot.duration = movie.decoder.duration_us().unwrap_or(0);
            snapshot.hardware = movie.decoder.hardware();
            snapshot.video_codec = movie.decoder.codec_name();
            snapshot.video_decoder = movie.decoder.decoder_name();
            snapshot.video_threads = movie.decoder.threads();
            snapshot.size = movie.size;
            snapshot.audio = movie.audio.is_some();
            if let Some(output) = &movie.audio {
                snapshot.peaks = output.peaks();
                snapshot.audio_format = output.output_format();
                snapshot.audio_codec = output.codec_name();
                snapshot.audio_decoder = output.decoder_name();
            }
            snapshot.audio_track = movie.audio.as_ref().map_or(0, |a| a.track());
            snapshot.audio_labels = movie.audio_tracks.clone();
            snapshot.cache = movie
                .history
                .extra_bytes()
                .saturating_add(self.review.info.reference.map_or(0, |r| r.bytes));
            snapshot.hits = movie.cache_hits;
            snapshot.refills = movie.refills;
            snapshot.prerolls = movie.prerolls;
            snapshot.preroll_hits = movie.preroll_hits;
            if let Some(sample) = movie.current() {
                snapshot.display_aspect = sample.image.display_aspect();
                snapshot.hdr = match sample.transfer {
                    16 => "pq",
                    18 => "hlg",
                    _ => "sdr",
                };
                snapshot.position = sample.us;
                snapshot.frame = sample
                    .number
                    .or_else(|| self.review.map.number(sample.us, sample.occurrence()));
            }
        }
        snapshot
    }
    fn update(&mut self) {
        self.refresh_reference();
        *self.view.lock().unwrap() = self.snapshot();
    }
    fn refresh_memory(&mut self) {
        self.gpu = self.display.as_ref().and_then(Presenter::memory_budget);
        if let Some(movie) = &mut self.movie {
            if let Some(other) = &mut movie.companion {
                other.set_limit(self.config.frame_limit_mib.saturating_mul(1024 * 1024));
            }
            // Reserve one full frame even when the pinned surface still shares
            // storage with the current frame or an entry in the history.
            let limit = self
                .config
                .frame_limit_mib
                .saturating_mul(1024 * 1024)
                .saturating_sub(self.review.info.reference.map_or(0, |r| r.bytes));
            let budget = self.gpu.map_or(limit, |info| {
                available_history(
                    limit,
                    movie.history.extra_bytes(),
                    info.budget_bytes,
                    info.usage_bytes,
                )
            });
            movie.set_history_budget(budget);
        }
    }
    fn notify(&mut self, name: &str) {
        if self.plugins.listens_to(name) {
            self.refresh_reference();
            self.plugins.notify(name, &self.snapshot());
        }
    }
    fn finish(&self) {
        self.checkpoint();
        if let Err(e) = self.config.remember_audio(&self.baseline) {
            diagnostic!("Saving volume: {e}");
        }
    }
    fn checkpoint(&self) {
        if self.config.resume
            && let (Some(movie), Some(list)) = (&self.movie, &self.playlist)
            && let Some(frame) = movie.current()
        {
            let pos = if movie.ended { 0 } else { frame.us };
            if let Err(e) = self.positions.save(list.current(), pos) {
                diagnostic!("Resume: {e}");
            }
        }
    }
    fn poll_subtitles(&mut self) -> bool {
        let Some(movie) = &self.movie else {
            return false;
        };
        let time = movie
            .media_time()
            .saturating_sub(i64::from(self.config.subtitle_delay) * 1000);
        let mut changed = self.subtitles.poll(time);
        if let (Some(display), Some(frame)) = (&mut self.display, movie.current()) {
            self.subtitles
                .present(time, frame.image.display_aspect(), movie.playing(), display);
        }
        if changed || self.sub_labels.len() != self.subtitles.count() {
            self.sub_labels = self.subtitles.tracks().into();
        }
        if let Some(error) = self.subtitles.take_error() {
            self.last_error = error;
            changed = true;
        }
        if self.subtitles.index() == 0 && self.caption.is_empty() {
            return changed;
        }
        let text = self.subtitles.text_at(time);
        if text == self.caption {
            return changed;
        }
        text.clone_into(&mut self.caption);
        true
    }
    fn load_current(&mut self, auto: bool) -> Result<(), String> {
        self.load_candidate(auto, auto)
    }

    fn load_candidate(&mut self, auto: bool, skip_failed: bool) -> Result<(), String> {
        let result = self.try_open(auto, skip_failed);
        if result.is_err() && self.movie.is_none() {
            // Do not leave the previous movie's last pixels on screen when
            // the next source (or an entire folder) failed to open.
            self.display = None;
            self.gpu = None;
        }
        result
    }
    fn try_open(&mut self, auto: bool, skip_failed: bool) -> Result<(), String> {
        self.recovery = Recovery::default();
        self.skipped = 0;
        if self.display.as_ref().is_some_and(Presenter::device_lost) {
            self.movie = None;
            self.display = None;
            Arc::make_mut(&mut self.review.info).reference = None;
        }
        self.clear_reference()?;
        // Release the previous decoder pool and subtitle workers before opening
        // the next file, even if the next decoder cannot be initialized.
        self.movie = None;
        if let Some(d) = &mut self.display {
            self.preview.clear(d);
            d.clear_subtitle()?;
        }
        self.preview = Preview::default();
        let was_zoomed = self.review.info.zoom != 100;
        self.review = ReviewState::default();
        self.notice.1 = Arc::default();
        self.subtitles = Subtitles::default();
        self.sub_labels = Arc::default();
        self.caption.clear();
        // Keep the video device and presentation resources off the idle
        // startup path. The GPUI thread owns host and keeps pumping messages.
        let resume = |path: &std::path::Path| {
            if !auto && self.config.resume {
                self.positions.lookup(path)
            } else {
                None
            }
        };
        let mut initial = None;
        if self.display.is_none() {
            let probe = if matches!(self.parent, Parent::Waiting(_)) {
                let path = self.playlist.as_ref().ok_or("no playlist")?.current();
                // Read the saved position alongside the file probe, while GPUI starts.
                let source = vcat_decode::Source::probe(path).map(|input| (input, resume(path)));
                self.parent.receive(&mut self.video_rect)?;
                Some(source)
            } else {
                None
            };
            let prepared = Presenter::prepare()?;
            // Preserve the normal playlist skip policy for probe and decode errors.
            if let Some(source) = probe {
                initial = Some(source.and_then(|(source, saved)| {
                    Movie::decode_first(source, &self.config, prepared.decoder_device())
                        .map(|(decoder, first)| (decoder, first, saved))
                }));
            }
            let host = self.parent.wait(&mut self.video_rect)?;
            let size = self.video_rect.map(|(_, w, h)| (w, h));
            self.display = Some(match host {
                #[cfg(all(test, target_os = "macos"))]
                0 => {
                    let (w, h) = size.ok_or("Missing offscreen size")?;
                    prepared.offscreen(w, h)?
                }
                // SAFETY: Handle is owned by the live GPUI window for this worker.
                _ => unsafe { prepared.attach(host, size)? },
            });
        }
        let display = self.display.as_mut().unwrap();
        if was_zoomed {
            display.set_view(1., 0., 0.)?;
        }
        display.set_tone_mapping(self.config.tone_mapping)?;
        display.set_native_hdr(self.config.native_hdr)?;
        let list = self.playlist.as_mut().ok_or("no playlist")?;
        let wrap = auto && self.config.repeat == vcat_controls::Repeat::All;
        let (decoder, first, saved) = loop {
            let path = list.current();
            match initial.take().unwrap_or_else(|| {
                Movie::read_first(path, &self.config, display.decoder_device())
                    .map(|(decoder, first)| (decoder, first, resume(path)))
            }) {
                Ok(source) => break source,
                Err(reason) => {
                    if !skip_failed || display.device_lost() {
                        return Err(reason);
                    }
                    diagnostic!("Skipping {reason}");
                    self.skipped += 1;
                    if self.skipped >= list.len() || (!wrap && list.index() + 1 == list.len()) {
                        return Err(format!(
                            "再生できるファイルがありません（{}件） {reason}",
                            self.skipped
                        ));
                    }
                    if list.next_file().is_none() {
                        list.rewind();
                    }
                    display.pump()?;
                }
            }
        };
        let path = list.current();
        let movie = self.movie.insert(Movie::from_first(
            decoder,
            first,
            &self.config,
            saved,
            display,
        )?);
        movie.review_mode = self.dock == Dock::Review;
        // Submit the first image without waiting for the UI's next poll.
        // Its exact caption/layout bounds will be reconciled in View::render.
        if let Some((top, w, h)) = self.video_rect {
            display.resize(0, top, w, h)?;
        }
        // Open the audio stream before subtitle discovery starts reading the
        // same file. Movie::play starts both clocks at the selected frame.
        if let Err(e) = movie.configure_audio(path, &self.config, self.has_com, false) {
            diagnostic!("Audio unavailable: {e}");
        }
        self.subtitles = Subtitles::open(path);
        if let Err(e) = self
            .subtitles
            .select(&self.config.subtitle_track.to_string())
        {
            diagnostic!("Subtitles: {e}");
        }
        if auto || self.config.autoplay {
            movie.play();
        }
        self.refresh_memory();
        if self.dock == Dock::Review
            && let Err(e) = self.review_details()
        {
            diagnostic!("Review: {e}");
        }
        if (self.frame_numbers || self.dock == Dock::Review)
            && let Err(e) = self.identify_after_seek()
        {
            diagnostic!("Frame number: {e}");
        }
        if self.skipped > 0 {
            self.note(format!(
                "再生できないファイルを {} 件スキップしました",
                self.skipped
            ));
        }
        self.notify("open");
        if self.movie.as_ref().is_some_and(Movie::playing) {
            self.notify("play");
        }
        Ok(())
    }
    fn open(&mut self, path: PathBuf) -> Result<(), String> {
        let single = path.is_file();
        let list = if single {
            Playlist::from_file(&path)?
        } else {
            Playlist::open(&path)?
        };
        self.checkpoint();
        // Dropping a scan's private receiver also discards any stale results.
        self.scanning = None;
        self.playlist = Some(list);
        let opened = self.load_candidate(false, !single && self.config.auto_next);
        if single {
            let path = self.playlist.as_ref().unwrap().current().to_owned();
            let (tx, rx) = mpsc::channel();
            self.scanning = Some(rx);
            thread::spawn(move || {
                let _ = tx.send(Playlist::open(&path));
            });
        }
        opened
    }
    fn complete_scan(&mut self, wait: bool) {
        let Some(rx) = self.scanning.as_ref() else {
            return;
        };
        let result = if wait {
            rx.recv().ok()
        } else {
            match rx.try_recv() {
                Ok(list) => Some(list),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => None,
            }
        };
        self.scanning = None;
        match result {
            Some(Ok(list)) => {
                self.playlist = Some(list);
                self.update();
            }
            Some(Err(err)) => diagnostic!("Playlist: {err}"),
            None => (),
        }
    }
    fn change(&mut self, back: bool, auto: bool) -> Result<(), String> {
        self.complete_scan(true);
        if !auto {
            self.checkpoint();
        }
        let list = self.playlist.as_mut().ok_or("no playlist")?;
        let target = if back {
            list.prev_file()
        } else if auto
            && self.config.repeat == vcat_controls::Repeat::All
            && list.index() + 1 == list.len()
        {
            Some(list.rewind())
        } else {
            list.next_file()
        };
        if target.is_some() {
            self.load_current(auto)?;
        }
        Ok(())
    }
    fn end_of_file(&mut self) -> Result<(), String> {
        self.checkpoint();
        self.notify("eof");
        if self.config.repeat == vcat_controls::Repeat::One {
            self.execute(Command::Play)?;
        } else if self.config.auto_next {
            self.change(false, true)?;
        }
        Ok(())
    }
    fn volume(&mut self, volume: u8, muted: bool) {
        let cfg = Arc::make_mut(&mut self.config);
        cfg.volume = volume.min(100);
        cfg.muted = muted;
        if let Some(a) = self.movie.as_mut().and_then(|m| m.audio.as_mut()) {
            a.set_volume(self.config.volume, muted);
        }
    }
    fn audio_settings(
        &mut self,
        speed: u16,
        track: Track,
        delay: i32,
        explicit: bool,
    ) -> Result<(), String> {
        let mut cfg = (*self.config).clone();
        cfg.speed = speed.clamp(25, 400);
        cfg.audio_track = track;
        cfg.audio_delay = delay;
        self.switch_output(cfg, explicit)
    }
    fn switch_output(&mut self, cfg: Config, explicit: bool) -> Result<(), String> {
        if let (Some(list), Some(movie)) = (&self.playlist, &mut self.movie) {
            movie.configure_audio(list.current(), &cfg, self.has_com, explicit)?;
        }
        self.config = Arc::new(cfg);
        self.notify("audio");
        Ok(())
    }
    fn execute(&mut self, cmd: Command) -> Answer {
        use Command::*;
        match cmd {
            Speed(n) => {
                self.audio_settings(n, self.config.audio_track, self.config.audio_delay, false)?
            }
            SpeedUp => {
                return self.execute(Speed(
                    (self.config.speed + self.config.options.speed_step).min(400),
                ));
            }
            SpeedDown => {
                return self.execute(Speed(
                    self.config
                        .speed
                        .saturating_sub(self.config.options.speed_step)
                        .max(25),
                ));
            }
            Set(pref) => self.set_preference(pref)?,
            Decoder {
                audio,
                codec,
                decoder,
            } => self.select_decoder(audio, &codec, &decoder)?,
            StepRate(rate) => Arc::make_mut(&mut self.config).step_rate = rate,
            SeekForward | SeekBackward => {
                let pos = self
                    .movie
                    .as_ref()
                    .and_then(Movie::current)
                    .ok_or("open a file first")?
                    .us;
                let jump = i64::from(self.config.options.seek_seconds) * 1_000_000;
                let delta = if cmd == SeekForward { jump } else { -jump };
                return self.execute(Seek(pos.saturating_add(delta).max(0)));
            }
            AudioTrack(track) => {
                self.audio_settings(self.config.speed, track, self.config.audio_delay, true)?
            }
            AudioLayout(layout) => {
                let mut cfg = (*self.config).clone();
                cfg.audio_layout = layout;
                self.switch_output(cfg, true)?;
            }
            AudioDevice(id) => {
                if let Some(ref device) = id
                    && !crate::audio::output_devices()?
                        .iter()
                        .any(|(found, _)| found == device)
                {
                    return Err("指定の音声出力デバイスが見つかりません".into());
                }
                let mut cfg = (*self.config).clone();
                cfg.audio_device = id;
                self.switch_output(cfg, true)?;
            }
            AudioDelay(ms) => {
                self.audio_settings(self.config.speed, self.config.audio_track, ms, false)?
            }
            NextAudio => {
                let m = self.movie.as_ref().ok_or("open a video first")?;
                let n = m.audio.as_ref().map_or(0, |a| a.track());
                return self.execute(AudioTrack(if n < m.audio_tracks.len() {
                    Track::Number(n + 1)
                } else {
                    Track::Off
                }));
            }
            Subtitle(track) => {
                if self.movie.is_some() {
                    self.subtitles.select(&track.to_string())?;
                }
                Arc::make_mut(&mut self.config).subtitle_track = track;
                self.notify("subtitle");
            }
            NextSubtitle => {
                let n = self.subtitles.index();
                return self.execute(Subtitle(if n < self.subtitles.count() {
                    Track::Number(n + 1)
                } else {
                    Track::Off
                }));
            }
            SubtitleAdd(path) => {
                if self.movie.is_none() {
                    return Err("open a video first".into());
                }
                self.subtitles.add(&path)?;
                self.sub_labels = self.subtitles.tracks().into();
            }
            SubtitleDelay(ms) => Arc::make_mut(&mut self.config).subtitle_delay = ms,
            SubtitleSize(size) => Arc::make_mut(&mut self.config).subtitle_size = size,
            ToneMapping(auto) => {
                if let Some(display) = &mut self.display {
                    display.set_tone_mapping(auto)?;
                }
                Arc::make_mut(&mut self.config).tone_mapping = auto;
            }
            NativeHdr(enabled) => {
                if let Some(display) = &mut self.display {
                    display.set_native_hdr(enabled)?;
                }
                Arc::make_mut(&mut self.config).native_hdr = enabled;
            }
            Resume(value) => {
                self.review.map.set_persistent(value);
                Arc::make_mut(&mut self.config).resume = value;
            }
            AutoNext(value) => Arc::make_mut(&mut self.config).auto_next = value,
            Autoplay(value) => Arc::make_mut(&mut self.config).autoplay = value,
            Hwdec(value) => {
                let mut next = (*self.config).clone();
                next.hwdec = value;
                self.switch_video(&next)?;
                self.config = Arc::new(next);
            }
            BackstepRate(rate) => Arc::make_mut(&mut self.config).backstep_rate = rate,
            Rewind(true) => return self.start_rewind(),
            Rewind(false) => self.stop_rewind(),
            CacheLimit(mib) => {
                if self
                    .review
                    .info
                    .reference
                    .is_some_and(|r| r.bytes > mib.saturating_mul(1024 * 1024))
                {
                    self.clear_reference()?;
                    self.note("履歴容量に合わせて基準コマを解除しました");
                }
                Arc::make_mut(&mut self.config).frame_limit_mib = mib;
                self.refresh_memory();
            }
            Bind(device, key, text) => Arc::make_mut(&mut self.config).bind(device, &key, &text)?,
            Profile(name) => self.select_profile(&name)?,
            SaveProfile(name) => self.save_profile(&name)?,
            SaveSettings => self.save_profile(&self.config.profile.clone())?,
            DeleteProfile(name) => {
                Arc::make_mut(&mut self.config).delete_profile(&name)?;
                Arc::make_mut(&mut self.baseline).profiles = self.config.profiles.clone();
            }
            Settings(tab) => {
                self.panel_request = (self.panel_request.0.wrapping_add(1), tab);
            }
            Open(path) => self.open(path)?,
            Next => self.change(false, false)?,
            Prev => self.change(true, false)?,
            Volume(level) => self.volume(
                level,
                self.config.muted && !self.config.options.unmute_on_adjust,
            ),
            VolumeUp | VolumeDown => {
                let step = self.config.options.volume_step as u8;
                let level = if cmd == VolumeUp {
                    self.config.volume.saturating_add(step)
                } else {
                    self.config.volume.saturating_sub(step)
                };
                return self.execute(Volume(level.min(100)));
            }
            Mute => self.volume(self.config.volume, !self.config.muted),
            Repeat(mode) => Arc::make_mut(&mut self.config).repeat = mode,
            Plugin(name) => {
                self.complete_scan(true);
                if self.movie.is_some()
                    && let Err(e) = self.review_details()
                {
                    diagnostic!("Plugin review metadata: {e}");
                }
                let mut answer = String::new();
                for cmd in self.plugins.run(&name, &self.snapshot())? {
                    answer = self.execute(cmd)?;
                }
                return Ok(answer);
            }
            EnablePlugin(name, enable) => {
                self.plugins
                    .set_enabled(Arc::make_mut(&mut self.config), name, enable)?
            }
            PluginOption(name, key, value) => {
                self.plugins
                    .set_option(Arc::make_mut(&mut self.config), name, key, value)?
            }
            ReloadPlugins => {
                self.plugins.reload(&self.config)?;
                return Ok(self.plugins.names());
            }
            Review(action) => return self.review_command(action),
            Get(key) => {
                if key == "frame"
                    && self
                        .movie
                        .as_ref()
                        .and_then(Movie::current)
                        .is_some_and(|s| s.number.is_none() || self.review.pending.is_some())
                {
                    if self.review.pending.is_none() {
                        self.identify_after_seek()?;
                        self.update();
                    }
                    if self.review.map.target.is_some() || self.review.pending.is_some() {
                        return Ok("indexing".into());
                    }
                }
                match key.as_str() {
                    "plugin-commands" => return Ok(self.plugins.names()),
                    // Query the native queue only on demand. No extra GPU calls
                    // are needed for snapshots or the periodic UI refresh.
                    "presented" => {
                        let count = self
                            .display
                            .as_ref()
                            .map_or(Ok(0), Presenter::present_count)?;
                        return Ok(count.to_string());
                    }
                    "markers" => self.load_markers()?,
                    "chapters" => self.load_chapters()?,
                    "playlist" => self.complete_scan(true),
                    _ => {}
                }
                return self.snapshot().get(&key);
            }
            Activate => {
                self.activation = self.activation.wrapping_add(1);
                self.update();
            }
            Status => return Ok(self.snapshot().status()),
            Quit => self.finish(),
            other => {
                self.cancel_jump();
                if let Some(display) = &mut self.display {
                    self.preview.clear(display);
                }
                let movie = self.movie.as_mut().ok_or("open a file first")?;
                let display = self.display.as_mut().ok_or("no display")?;
                let was_playing = movie.playing();
                match other {
                    Pause => {
                        self.recovery.cancel_resume();
                        movie.pause();
                    }
                    Toggle if was_playing => {
                        self.recovery.cancel_resume();
                        movie.pause();
                    }
                    Play | Toggle => {
                        if let Some((a, b)) = self.review.info.span.range()
                            && movie.current().is_none_or(|s| s.us < a || s.us >= b)
                        {
                            movie.seek(a, display)?;
                        } else if movie.ended {
                            movie.seek(0, display)?;
                        }
                        movie.play();
                    }
                    Step(n) if n.unsigned_abs() <= 1000 => {
                        self.recovery.cancel_resume();
                        // Large backwards jumps can reuse an index even when the
                        // regular playback prefix ended before the last seek.
                        let count = n.unsigned_abs() as usize;
                        if n < 0 {
                            self.review.map.release_idle();
                        }
                        if n < -1
                            && count > movie.history.before()
                            && let Some(number) = movie.current().and_then(|s| s.number)
                            && let dest = number.saturating_sub(count as u64).max(1)
                            && let Some((us, repeat)) = self.review.map.time(dest)
                        {
                            movie.pause();
                            movie.seek_with_index(
                                us,
                                repeat,
                                Some(dest),
                                Some(&self.review.map),
                                display,
                            )?;
                        } else {
                            let not_before = self.rewind.as_ref().and_then(|hold| hold.not_before);
                            movie.step_at(n, display, not_before)?;
                        }
                    }
                    Step(_) => return Err("maximum frame-step count is 1000".into()),
                    Seek(t) => movie.seek(t, display)?,
                    _ => unreachable!(),
                }
                let playing = movie.playing();
                if was_playing && !playing {
                    self.checkpoint();
                }
                if playing != was_playing {
                    self.notify(if playing { "play" } else { "pause" });
                }
                match other {
                    Step(_) => {
                        self.resolve_visible_frame()?;
                        self.notify("step");
                    }
                    Seek(_) => {
                        self.resolve_visible_frame()?;
                        self.notify("seek");
                    }
                    _ => (),
                }
            }
        }
        Ok(String::new())
    }
    fn dispatch(&mut self, cmd: Command, reply: Option<Sender<Answer>>) {
        let query = matches!(cmd, Command::Status | Command::Get(_) | Command::Activate);
        if !query {
            self.saved = false;
        }
        let result = self.execute(cmd);
        if !query {
            self.publish_result(&result);
        }
        if let Some(tx) = reply {
            let _ = tx.send(result);
        }
    }

    fn publish_result(&mut self, result: &Answer) {
        self.last_error = result.as_ref().err().cloned().unwrap_or_default();
        if let Err(err) = result {
            diagnostic!("{err}");
        }
        self.poll_subtitles();
        self.update();
    }

    fn run(&mut self, rx: Receiver<Action>) {
        self.update();
        let mut checked = Instant::now();
        loop {
            if let Some(display) = &mut self.display {
                if let Err(e) = display.pump() {
                    self.last_error = e;
                    self.update();
                } else {
                    self.preview.poll(display);
                }
            }
            self.complete_scan(false);
            self.poll_index();
            if self.poll_subtitles() {
                self.update();
            }
            if self.movie.is_some() && checked.elapsed() >= Duration::from_millis(500) {
                self.poll_devices();
                self.refresh_memory();
                checked = Instant::now();
                if self.movie.as_ref().is_some_and(|m| !m.playing()) {
                    self.update();
                }
            }
            let mut delay = Duration::from_millis(24);
            if let Some(movie) = self.movie.as_mut().filter(|m| m.playing()) {
                let result = movie.tick(
                    self.display.as_mut().unwrap(),
                    self.review.info.span.range(),
                );
                match result {
                    Ok(Some(wait)) => {
                        delay = wait.min(Duration::from_millis(if movie.audio.is_some() {
                            6
                        } else {
                            20
                        }));
                        if wait.is_zero() {
                            self.update();
                        } else if let Some(output) = &movie.audio {
                            // Audio still advances between frames of slow or VFR video.
                            self.view.lock().unwrap().peaks = output.peaks();
                        }
                    }
                    Ok(None) => {
                        if let Err(e) = self.end_of_file() {
                            self.last_error = e;
                        }
                        self.update();
                    }
                    Err(e) => {
                        if self.display.as_ref().is_some_and(Presenter::device_lost) {
                            self.recover_display();
                        } else {
                            movie.pause();
                            self.last_error = e;
                        }
                        self.update();
                    }
                }
            }
            if self.rewind.is_some() || self.movie.as_ref().is_some_and(Movie::preroll_pending) {
                delay = Duration::ZERO
            } else if self.review.map.target.is_some() || self.preview.active() {
                delay = delay.min(Duration::from_millis(6))
            }
            if self
                .display
                .as_ref()
                .is_some_and(Presenter::present_pending)
            {
                delay = delay.min(Duration::from_millis(2));
            }
            match rx.recv_timeout(delay) {
                #[cfg(test)]
                Ok(Action::RecreateVideo) => self.recover_display(),
                #[cfg(test)]
                Ok(Action::InvalidateAudio) => {
                    if let Some(movie) = &mut self.movie {
                        movie.audio = None;
                        movie.retry_output = true;
                        self.update();
                    }
                }
                Ok(Action::FrameNumbers(enabled)) => {
                    self.frame_numbers = enabled;
                    if let Err(e) = self.resolve_visible_frame() {
                        self.last_error = e;
                    }
                    self.update();
                }
                Ok(Action::Preview(point)) => {
                    if let (Some(display), Some(list)) = (&mut self.display, &self.playlist) {
                        if let Some((us, x)) = point
                            && self.movie.is_some()
                        {
                            self.preview.request(display, list.current(), us, x);
                        } else {
                            self.preview.clear(display);
                        }
                    }
                }
                Ok(Action::Resize(top, w, h)) => {
                    self.video_rect = Some((top, w, h));
                    if let Some(display) = &mut self.display
                        && let Err(e) = display.resize(0, top, w, h)
                    {
                        self.last_error = e;
                        self.update();
                    }
                }
                #[cfg(test)]
                Ok(Action::ObserveRewind(tx)) => self.observer = Some(tx),
                Ok(Action::Command(cmd, reply)) => {
                    if !matches!(
                        cmd,
                        Command::Get(_) | Command::Status | Command::Rewind(_) | Command::Activate
                    ) {
                        self.stop_rewind();
                    }
                    let quit = cmd == Command::Quit;
                    self.dispatch(cmd, reply);
                    if quit {
                        self.view.lock().unwrap().quit = true;
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.finish();
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {
                    if self.rewind.is_some() {
                        self.repeat_rewind();
                    } else if let Some(m) = &mut self.movie
                        && m.preroll_pending()
                        && let Some(display) = &mut self.display
                        && m.reserve_preroll(display, false)
                    {
                        m.preroll(display);
                    }
                }
            }
        }
    }
}
