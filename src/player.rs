use crate::{
    audio::ComApartment, history::available_history, plugins::Plugins, subtitles::Subtitles,
    video::Movie,
};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};
use vcat_controls::{Command, Config, Playlist, Positions, Track, VOLUME_STEP};
use vcat_render::{MemoryBudget, Presenter};

#[derive(Clone, Default, PartialEq)]
pub struct Snapshot {
    pub file: String,
    pub playing: bool,
    pub position: i64,
    pub duration: i64,
    pub frame: Option<u64>,
    pub size: (u32, u32),
    pub index: usize,
    pub count: usize,
    pub hardware: bool,
    pub audio: bool,
    pub peaks: [f32; 2],
    pub settings: Option<Arc<Config>>,
    pub saved: bool,
    pub panel_request: (u64, Option<usize>),
    pub hdr: &'static str,
    pub native_hdr_active: bool,
    pub audio_track: usize,
    pub audio_labels: Arc<[String]>,
    pub subtitle: usize,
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
            "speed" => format!("{:.2}", f64::from(cfg.speed) / 100.),
            "audio-track" => self.audio_track.to_string(),
            "audio-tracks" => labels(&self.audio_labels),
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
                "hdr10"
            } else {
                "sdr"
            }
            .into(),
            "hwdec" => if cfg.hwdec { "auto" } else { "no" }.into(),
            "resume" => cfg.resume.to_string(),
            "auto-next" => cfg.auto_next.to_string(),
            "autoplay" => cfg.autoplay.to_string(),
            "cache-limit" => cfg.frame_limit_mib.to_string(),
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
            "decoder" => if self.hardware { "d3d11va" } else { "cpu" }.into(),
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
            "refills" => self.refills.to_string(),
            "index" => self.index.to_string(),
            "count" => self.count.to_string(),
            "error" => self.error.clone(),
            _ => return Err(format!("no such property: {key}")),
        })
    }
    fn status(&self) -> String {
        [
            "state",
            "file",
            "index",
            "count",
            "position",
            "duration",
            "frame",
            "resolution",
            "decoder",
            "audio",
            "speed",
            "audio-track",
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
            "hwdec",
            "volume",
            "muted",
            "repeat",
            "cache-bytes",
            "cache-hits",
            "refills",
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

type Answer = Result<String, String>;
enum Action {
    Command(Command, Option<Sender<Answer>>),
    Resize(i32, u32, u32),
}

pub struct Handle {
    tx: Sender<Action>,
    view: Arc<Mutex<Snapshot>>,
    last_step: Option<Receiver<Answer>>,
}
impl Handle {
    pub fn start(hwnd: isize, config: Config, initial: Option<PathBuf>) -> Self {
        let (tx, rx) = mpsc::channel();
        let view = Arc::new(Mutex::new(Snapshot::default()));
        let shared = view.clone();
        let commands = tx.clone();
        thread::spawn(move || {
            let apartment = ComApartment::open();
            // SAFETY: hwnd belongs to this process' active GPUI window. Its UI
            // loop stays free to handle native messages while this worker runs.
            let display = match unsafe { Presenter::new(hwnd) } {
                Ok(d) => d,
                Err(err) => {
                    eprintln!("{err}");
                    shared.lock().unwrap().error = err;
                    return;
                }
            };
            let plugins = Plugins::load(&config);
            let mut player = Player {
                movie: None,
                playlist: None,
                display,
                config: Arc::new(config),
                positions: Positions::new(),
                subtitles: Subtitles::default(),
                sub_labels: Arc::default(),
                caption: String::new(),
                saved: false,
                panel_request: Default::default(),
                plugins,
                gpu: None,
                view: shared,
                has_com: apartment.is_some(),
                last_error: String::new(),
                scanning: None,
            };
            if let Err(e) = vcat_controls::serve(move |cmd| {
                let (reply, recv) = mpsc::channel();
                commands
                    .send(Action::Command(cmd, Some(reply)))
                    .map_err(|_| "closed")?;
                recv.recv_timeout(Duration::from_secs(10))
                    .map_err(|_| "no playback response")?
            }) {
                eprintln!("Local control: {e}");
            }
            if let Some(path) = initial {
                player.dispatch(Command::Open(path), None);
            }
            player.run(rx);
        });
        Self {
            tx,
            view,
            last_step: None,
        }
    }
    pub fn request_quit(&self) -> bool {
        self.tx.send(Action::Command(Command::Quit, None)).is_ok()
    }
    pub fn on_close(&self) -> impl Fn() -> bool + use<> {
        let tx = self.tx.clone();
        move || tx.send(Action::Command(Command::Quit, None)).is_err()
    }
    pub fn command(&self, cmd: Command) {
        let _ = self.tx.send(Action::Command(cmd, None));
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

impl Drop for Handle {
    fn drop(&mut self) {
        self.command(Command::Quit);
    }
}

struct Player {
    movie: Option<Movie>,
    playlist: Option<Playlist>,
    scanning: Option<Receiver<Result<Playlist, String>>>,
    display: Presenter,
    plugins: Plugins,
    gpu: Option<MemoryBudget>,
    config: Arc<Config>,
    positions: Positions,
    subtitles: Subtitles,
    sub_labels: Arc<[String]>,
    caption: String,
    saved: bool,
    panel_request: (u64, Option<usize>),
    view: Arc<Mutex<Snapshot>>,
    has_com: bool,
    last_error: String,
}

impl Player {
    fn snapshot(&self) -> Snapshot {
        let mut snapshot = Snapshot {
            error: self.last_error.clone(),
            gpu: self.gpu,
            volume: self.config.volume,
            muted: self.config.muted,
            repeat: self.config.repeat,
            settings: Some(self.config.clone()),
            saved: self.saved,
            panel_request: self.panel_request,
            subtitle: self.subtitles.index(),
            sub_labels: self.sub_labels.clone(),
            caption: self.caption.clone(),
            hdr: "none",
            native_hdr_active: self.display.native_hdr_active(),
            ..Default::default()
        };
        if let Some(list) = &self.playlist {
            snapshot.index = list.index() + 1;
            snapshot.count = list.len();
            snapshot.file = list.current().to_string_lossy().into_owned();
        }
        if let Some(movie) = &self.movie {
            snapshot.playing = movie.playing();
            snapshot.duration = movie.decoder.duration_us().unwrap_or(0);
            snapshot.hardware = movie.decoder.hardware();
            snapshot.size = movie.size;
            snapshot.audio = movie.audio.is_some();
            if let Some(output) = &movie.audio {
                snapshot.peaks = output.peaks();
            }
            snapshot.audio_track = movie.audio.as_ref().map_or(0, |a| a.track());
            snapshot.audio_labels = movie.audio_tracks.clone();
            snapshot.cache = movie.history.extra_bytes();
            snapshot.hits = movie.cache_hits;
            snapshot.refills = movie.refills;
            if let Some(sample) = movie.current() {
                snapshot.hdr = match sample.transfer {
                    16 => "pq",
                    18 => "hlg",
                    _ => "sdr",
                };
                snapshot.position = sample.us;
                snapshot.frame = sample.number;
            }
        }
        snapshot
    }
    fn update(&self) {
        *self.view.lock().unwrap() = self.snapshot();
    }
    fn refresh_memory(&mut self) {
        self.gpu = self.display.memory_budget();
        if let Some(movie) = &mut self.movie {
            let limit = self.config.frame_limit_mib.saturating_mul(1024 * 1024);
            let budget = self.gpu.map_or(limit, |info| {
                available_history(
                    limit,
                    movie.history.extra_bytes(),
                    info.budget_bytes,
                    info.usage_bytes,
                )
            });
            movie.history.set_budget(budget);
        }
    }
    fn notify(&mut self, name: &str) {
        if !self.config.plugins.is_empty() {
            self.plugins.notify(name, &self.snapshot());
        }
    }
    fn checkpoint(&self) {
        if self.config.resume
            && let (Some(movie), Some(list)) = (&self.movie, &self.playlist)
            && let Some(frame) = movie.current()
        {
            let pos = if movie.ended { 0 } else { frame.us };
            if let Err(e) = self.positions.save(list.current(), pos) {
                eprintln!("Resume: {e}");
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
        // Release the previous decoder pool and subtitle workers before opening
        // the next file, even if the next decoder cannot be initialized.
        self.movie = None;
        self.subtitles = Subtitles::default();
        self.sub_labels = Arc::default();
        self.caption.clear();
        let path = self.playlist.as_ref().unwrap().current();
        self.display.set_tone_mapping(self.config.tone_mapping)?;
        self.display.set_native_hdr(self.config.native_hdr)?;
        let movie = self.movie.insert(Movie::open(
            path,
            &self.config,
            &mut self.display,
            self.has_com,
        )?);
        self.subtitles = Subtitles::open(path);
        if let Err(e) = self
            .subtitles
            .select(&self.config.subtitle_track.to_string())
        {
            eprintln!("Subtitles: {e}");
        }
        if !auto
            && self.config.resume
            && let Some(pos) = self.positions.lookup(path)
            && movie.decoder.duration_us().is_none_or(|d| pos < d)
            && let Err(e) = movie.seek(pos, &mut self.display)
        {
            eprintln!("Resume: {e}");
            movie.seek(0, &mut self.display)?;
        }
        if auto || self.config.autoplay {
            movie.play();
        }
        self.refresh_memory();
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
        self.load_current(false)?;
        if single {
            let path = self.playlist.as_ref().unwrap().current().to_owned();
            let (tx, rx) = mpsc::channel();
            self.scanning = Some(rx);
            thread::spawn(move || {
                let _ = tx.send(Playlist::open(&path));
            });
        }
        Ok(())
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
            Some(Err(err)) => eprintln!("Playlist: {err}"),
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
        if let (Some(list), Some(movie)) = (&self.playlist, &mut self.movie) {
            movie.configure_audio(list.current(), &cfg, self.has_com, explicit)?;
        }
        self.config = Arc::new(cfg);
        Ok(())
    }
    fn execute(&mut self, cmd: Command) -> Answer {
        use Command::*;
        match cmd {
            Speed(n) => {
                self.audio_settings(n, self.config.audio_track, self.config.audio_delay, false)?
            }
            SpeedUp => return self.execute(Speed((self.config.speed + 25).min(400))),
            SpeedDown => return self.execute(Speed(self.config.speed.saturating_sub(25).max(25))),
            AudioTrack(track) => {
                self.audio_settings(self.config.speed, track, self.config.audio_delay, true)?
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
                self.display.set_tone_mapping(auto)?;
                Arc::make_mut(&mut self.config).tone_mapping = auto;
            }
            NativeHdr(enabled) => {
                self.display.set_native_hdr(enabled)?;
                Arc::make_mut(&mut self.config).native_hdr = enabled;
            }
            Resume(value) => Arc::make_mut(&mut self.config).resume = value,
            AutoNext(value) => Arc::make_mut(&mut self.config).auto_next = value,
            Autoplay(value) => Arc::make_mut(&mut self.config).autoplay = value,
            Hwdec(value) => Arc::make_mut(&mut self.config).hwdec = value,
            CacheLimit(mib) => {
                Arc::make_mut(&mut self.config).frame_limit_mib = mib;
                self.refresh_memory();
            }
            SaveSettings => {
                self.config.save()?;
                self.saved = true;
            }
            Settings(tab) => {
                self.panel_request = (self.panel_request.0.wrapping_add(1), tab);
            }
            Open(path) => self.open(path)?,
            Next => self.change(false, false)?,
            Prev => self.change(true, false)?,
            Volume(level) => self.volume(level, false),
            VolumeUp => self.volume(self.config.volume.saturating_add(VOLUME_STEP), false),
            VolumeDown => self.volume(self.config.volume.saturating_sub(VOLUME_STEP), false),
            Mute => self.volume(self.config.volume, !self.config.muted),
            Repeat(mode) => Arc::make_mut(&mut self.config).repeat = mode,
            Plugin(name) => {
                if let Some(builtin) = self.plugins.run(&name, &self.snapshot())? {
                    return self.execute(builtin);
                }
            }
            Get(key) => return self.snapshot().get(&key),
            Status => return Ok(self.snapshot().status()),
            Quit => self.checkpoint(),
            other => {
                let movie = self.movie.as_mut().ok_or("open a file first")?;
                let was_playing = movie.playing();
                match other {
                    Pause => movie.pause(),
                    Toggle if was_playing => movie.pause(),
                    Play | Toggle => {
                        if movie.ended {
                            movie.seek(0, &mut self.display)?;
                        }
                        movie.play();
                    }
                    Step(n) if n.unsigned_abs() <= 1000 => movie.step(n, &mut self.display)?,
                    Step(_) => return Err("maximum frame-step count is 1000".into()),
                    Seek(t) => movie.seek(t, &mut self.display)?,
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
                    Step(_) => self.notify("step"),
                    Seek(_) => self.notify("seek"),
                    _ => (),
                }
            }
        }
        Ok(String::new())
    }
    fn dispatch(&mut self, cmd: Command, reply: Option<Sender<Answer>>) {
        let query = matches!(cmd, Command::Status | Command::Get(_));
        if !query {
            self.saved = false;
        }
        let result = self.execute(cmd);
        if !query {
            self.last_error = result.as_ref().err().cloned().unwrap_or_default();
            if let Err(err) = &result {
                eprintln!("{err}");
            }
            self.poll_subtitles();
            self.update();
        }
        if let Some(tx) = reply {
            let _ = tx.send(result);
        }
    }
    fn run(&mut self, rx: Receiver<Action>) {
        self.update();
        let mut checked = Instant::now();
        loop {
            self.display.pump();
            self.complete_scan(false);
            if self.poll_subtitles() {
                self.update();
            }
            if self.movie.is_some() && checked.elapsed() >= Duration::from_millis(500) {
                self.refresh_memory();
                checked = Instant::now();
                if self.movie.as_ref().is_some_and(|m| !m.playing()) {
                    self.update();
                }
            }
            let mut delay = Duration::from_millis(24);
            if let Some(movie) = self.movie.as_mut().filter(|m| m.playing()) {
                let result = movie.tick(&mut self.display);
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
                        movie.pause();
                        self.last_error = e;
                        self.update();
                    }
                }
            }
            match rx.recv_timeout(delay) {
                Ok(Action::Resize(top, w, h)) => {
                    if let Err(e) = self.display.resize(0, top, w, h) {
                        self.last_error = e;
                        self.update();
                    }
                }
                Ok(Action::Command(cmd, reply)) => {
                    let quit = cmd == Command::Quit;
                    self.dispatch(cmd, reply);
                    if quit {
                        self.view.lock().unwrap().quit = true;
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    self.checkpoint();
                    break;
                }
                Err(RecvTimeoutError::Timeout) => (),
            }
        }
    }
}
