//! Discovery, selection and time-based lookup. All automatic disk access runs
//! off the playback thread. Dropping a selection disconnects its private worker.
mod overlay;
use overlay::Overlay;
use std::{
    fs,
    path::{self, Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
};
use vcat_decode::subtitles::{AssHeader, AssScript, Bitmap, Cue, Event, Input, Kind};

const SECOND: i64 = 1_000_000;
const MAX_TRACKS: usize = 128;
const MAX_CUES: usize = 65_536;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const IMAGE_BUDGET: usize = 16 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq)]
enum Source {
    Sidecar(PathBuf, u32),
    Embedded(u32),
}

struct Track {
    label: String,
    source: Source,
    preferred: bool,
    kind: Kind,
}

fn external(path: PathBuf) -> Result<Vec<Track>, String> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let ext = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if ext == "idx" {
        let tracks = Input::external(&path)?.tracks();
        if tracks.is_empty() {
            return Err("VobSub の字幕トラックがありません".into());
        }
        return Ok(tracks
            .into_iter()
            .map(|t| Track {
                label: format!("{name} · {}", t.label),
                source: Source::Sidecar(path.clone(), t.stream),
                preferred: true,
                kind: t.kind,
            })
            .collect());
    }
    Ok(vec![Track {
        label: name,
        source: Source::Sidecar(path, 0),
        preferred: true,
        kind: match ext.as_str() {
            "sup" => Kind::Bitmap,
            "ass" | "ssa" => Kind::Ass,
            _ => Kind::Text,
        },
    }])
}

fn discover(video: &Path) -> Vec<Track> {
    let stem = video
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let mut matches = Vec::new();
    if let Some(dir) = video.parent()
        && let Ok(files) = fs::read_dir(dir)
    {
        for entry in files.flatten() {
            let path = entry.path();
            let extension = path
                .extension()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            if !matches!(
                extension.as_str(),
                "srt" | "vtt" | "webvtt" | "ass" | "ssa" | "idx" | "sup"
            ) {
                continue;
            }
            let base = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .to_ascii_lowercase();
            let Some(suffix) = base.strip_prefix(&stem) else {
                continue;
            };
            if (suffix.is_empty() || suffix.starts_with('.')) && path != video && path.is_file() {
                matches.push((!suffix.is_empty(), path));
                if matches.len() == 64 {
                    break;
                }
            }
        }
    }
    // Exact sidecars precede language variants, then embedded streams in container order.
    matches.sort_unstable();
    let mut tracks: Vec<_> = matches
        .into_iter()
        .filter_map(|(_, p)| external(p).ok())
        .flatten()
        .take(MAX_TRACKS)
        .collect();
    if let Ok(input) = Input::embedded(video) {
        tracks.extend(input.tracks().into_iter().map(|t| Track {
            label: format!("内蔵 {}", t.label),
            source: Source::Embedded(t.stream),
            preferred: t.preferred,
            kind: t.kind,
        }));
    }
    tracks
}

#[derive(Default)]
struct Window {
    start: i64,
    end: i64,
    refresh_at: i64,
    cues: Vec<Cue>,
    latest_end: Vec<i64>,
    valid: std::ops::Range<i64>,
    text: String,
    script: Option<Result<Arc<AssScript>, String>>,
    active: bool,
    animated: bool,
    images: Vec<Bitmap>,
}

impl Window {
    fn new(
        start: i64,
        end: i64,
        mut cues: Vec<Cue>,
        header: &Result<Option<AssHeader>, String>,
    ) -> Self {
        let script = match header {
            Ok(Some(h)) if !cues.is_empty() => Some(h.script(&cues).map(Arc::new)),
            Err(e) => Some(Err(e.clone())),
            _ => None,
        };
        cues.sort_by_key(|c| c.start_us);
        // An early long caption can outlive several short overlapping ones.
        let mut latest = i64::MIN;
        let latest_end = cues
            .iter()
            .map(|c| {
                latest = latest.max(c.end_us);
                latest
            })
            .collect();
        Self {
            start,
            end,
            refresh_at: end.saturating_sub(2 * SECOND),
            cues,
            latest_end,
            script,
            ..Self::default()
        }
    }

    fn text_at(&mut self, us: i64) -> &str {
        // Cache the whole interval, so forward and reverse steps within
        // the same cue never re-render an unchanged subtitle.
        if self.valid.contains(&us) {
            return &self.text;
        }
        let first = self.latest_end.partition_point(|&end| end <= us);
        let past = self.cues.partition_point(|c| c.start_us <= us);
        let mut previous = self
            .cues
            .get(past.wrapping_sub(1))
            .map_or(i64::MIN, |c| c.start_us);
        if first > 0 {
            previous = previous.max(self.latest_end[first - 1]);
        }
        let mut next = self.cues.get(past).map_or(i64::MAX, |c| c.start_us);
        let mut lines = Vec::new();
        let mut bytes = 0;
        self.active = false;
        self.animated = false;
        for c in &self.cues[first..past] {
            if c.end_us <= us {
                previous = previous.max(c.end_us);
                continue;
            }
            next = next.min(c.end_us);
            // A vector drawing has no plain text, but still needs libass.
            self.active = true;
            self.animated |= c.animated();
            if c.text.is_empty() || lines.contains(&c.text.as_str()) {
                continue;
            }
            bytes += c.text.len();
            if bytes > 64 * 1024 || lines.len() >= 64 {
                continue;
            }
            lines.push(c.text.as_str());
        }
        self.valid = previous..next;
        self.text = lines.join("\n");
        &self.text
    }
}

fn cue_bytes(c: &Cue) -> usize {
    c.text.len() + c.ass.as_ref().map_or(0, |s| s.len())
}

fn push(cues: &mut Vec<Cue>, bytes: &mut usize, cue: Cue) -> Result<(), String> {
    *bytes += cue_bytes(&cue);
    if *bytes > MAX_BYTES || cues.len() >= MAX_CUES {
        return Err("subtitle track exceeds the cue or memory limit".into());
    }
    cues.push(cue);
    Ok(())
}

fn sidecar(path: &Path) -> Result<Window, String> {
    let mut reader = Input::sidecar(path)?;
    let header = reader.ass_header();
    let mut cues = Vec::new();
    let mut bytes = 0;
    while let Some(Event::Cue(cue)) = reader.read()? {
        push(&mut cues, &mut bytes, cue)?;
    }
    if cues.is_empty() {
        return Err(format!("no text cues in {}", path.display()));
    }
    Ok(Window::new(0, i64::MAX, cues, &header))
}

// Keep at most one short lookahead and the recent history. Reuse the open
// demuxer during continuous playback instead of re-reading the whole video.
fn stream(
    video: &Path,
    source: &Source,
    requests: Receiver<i64>,
    updates: &Sender<Result<Window, String>>,
) -> Result<(), String> {
    let open = || match source {
        Source::Embedded(stream) => Input::embedded(video)?.select(*stream),
        Source::Sidecar(path, stream) => Input::external(path)?.select(*stream),
    };
    let mut reader = open()?;
    let header = reader.ass_header();
    let mut cues: Vec<Cue> = Vec::new();
    let mut images: Vec<Bitmap> = Vec::new();
    let (mut start, mut end) = (0_i64, 0_i64);
    while let Ok(us) = requests.recv() {
        let past = us.saturating_sub(30 * SECOND).max(0);
        let embedded = matches!(source, Source::Embedded(_));
        if us < start || (embedded && us > end.saturating_add(10 * SECOND)) {
            if embedded {
                reader.seek(past)?;
            } else {
                // Raw SUP has no random-access index. Restart the independent
                // subtitle reader only when going back outside its history.
                reader = open()?;
            }
            cues.clear();
            images.clear();
            start = past;
        }
        start = start.max(past);
        cues.retain(|c| c.end_us > start);
        images.retain(|b| b.end_us > start);
        let mut bytes = cues.iter().map(cue_bytes).sum();
        let image_bytes = |b: &Bitmap| b.image.as_ref().map_or(0, |i| i.pixels.len());
        let mut used = images.iter().map(image_bytes).sum::<usize>();
        end = us.saturating_add(10 * SECOND);
        loop {
            // No new position is queued while a request is in flight.
            if matches!(requests.try_recv(), Err(TryRecvError::Disconnected)) {
                return Ok(());
            }
            match reader.read()? {
                Some(Event::Cue(cue)) => push(&mut cues, &mut bytes, cue)?,
                Some(Event::Bitmap(b)) => {
                    // A new composition replaces the entire preceding display
                    // set, even if its duration was unspecified (common in PGS).
                    let pts = b.start_us;
                    if let Some(prev) = images.last_mut() {
                        prev.end_us = prev.end_us.min(pts);
                    }
                    used += image_bytes(&b);
                    images.push(b);
                    // Trim expired history first, then shorten the lookahead.
                    // An active image and the next set are never dropped.
                    while images.len() > 1
                        && images[0].end_us <= us
                        && (images[0].end_us <= start || used > IMAGE_BUDGET || images.len() > 512)
                    {
                        let old = images.remove(0);
                        used -= image_bytes(&old);
                        start = start.max(old.end_us);
                    }
                    if pts >= end || (pts > us && (used >= IMAGE_BUDGET || images.len() >= 512)) {
                        end = pts;
                        break;
                    }
                }
                Some(Event::Position(pts)) if pts >= end => break,
                Some(Event::Position(_)) => {}
                None => {
                    end = i64::MAX;
                    break;
                }
            }
        }
        let done = start == 0 && end == i64::MAX;
        let mut window = Window::new(
            start,
            end,
            if done {
                std::mem::take(&mut cues)
            } else {
                cues.clone()
            },
            &header,
        );
        window.images = if done {
            std::mem::take(&mut images)
        } else {
            images.clone()
        };
        if window.refresh_at <= us {
            window.refresh_at = end;
        }
        if updates.send(Ok(window)).is_err() || done {
            break;
        }
    }
    Ok(())
}

struct Loader {
    requests: Sender<i64>,
    updates: Receiver<Result<Window, String>>,
    busy: bool,
}

impl Loader {
    fn start(track: &Track, video: PathBuf) -> Self {
        let (requests, rx) = mpsc::channel();
        let (tx, updates) = mpsc::channel();
        let source = track.source.clone();
        let busy = matches!(source, Source::Sidecar(..)) && track.kind != Kind::Bitmap;
        thread::spawn(move || {
            if busy && let Source::Sidecar(path, _) = &source {
                let _ = tx.send(sidecar(path));
            } else if let Err(error) = stream(&video, &source, rx, &tx) {
                let _ = tx.send(Err(error));
            }
        });
        Self {
            requests,
            updates,
            busy,
        }
    }
}

#[derive(Default)]
pub struct Subtitles {
    video: PathBuf,
    discovery: Option<Receiver<Vec<Track>>>,
    tracks: Vec<Track>,
    requested: Option<usize>, // None = auto, 0 = off, 1.. = explicit selection
    index: usize,
    loader: Option<Loader>,
    window: Window,
    overlay: Overlay,
    error: Option<String>,
}

impl Subtitles {
    pub fn open(video: &Path) -> Self {
        let video = path::absolute(video).unwrap_or_else(|_| video.to_owned());
        let (tx, rx) = mpsc::channel();
        let path = video.clone();
        thread::spawn(move || {
            let _ = tx.send(discover(&path));
        });
        Self {
            video,
            discovery: Some(rx),
            ..Self::default()
        }
    }

    pub fn tracks(&self) -> Vec<String> {
        self.tracks.iter().map(|t| t.label.clone()).collect()
    }

    pub fn count(&self) -> usize {
        self.tracks.len()
    }
    pub fn index(&self) -> usize {
        self.index
    }
    pub fn take_error(&mut self) -> Option<String> {
        self.error.take()
    }
    pub fn text_at(&mut self, position_us: i64) -> &str {
        self.window.text_at(position_us)
    }

    pub fn select(&mut self, mode: &str) -> Result<(), String> {
        let requested = match mode {
            "auto" => None,
            "off" => Some(0),
            other => Some(
                other
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| (1..=MAX_TRACKS).contains(&n))
                    .ok_or("expected auto, off or a positive subtitle track number")?,
            ),
        };
        if self.discovery.is_none() && requested.is_some_and(|n| n > self.count()) {
            return Err("no such subtitle track".into());
        }
        self.requested = requested;
        self.error = None;
        self.activate();
        Ok(())
    }

    fn activate(&mut self) {
        let index = self.requested.unwrap_or_else(|| {
            self.tracks
                .iter()
                .position(|t| t.preferred)
                .map_or(1, |i| i + 1)
        });
        let index = if index > self.count() { 0 } else { index };
        if index == self.index && !self.overlay.failed {
            return;
        }
        self.index = index;
        self.window = Window::default();
        self.overlay.reset();
        self.loader = index
            .checked_sub(1)
            .map(|i| Loader::start(&self.tracks[i], self.video.clone()));
    }

    /// An explicit load is transactional: a broken file keeps the previous selection.
    pub fn add(&mut self, path: &Path) -> Result<(), String> {
        let mut path = path::absolute(path).map_err(|e| e.to_string())?;
        if path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("sub"))
        {
            path.set_extension("idx");
        }
        let tracks = external(path.clone())?;
        let window = if tracks[0].kind == Kind::Bitmap {
            let mut reader = Input::sidecar(&path)?;
            if !matches!(reader.read()?, Some(Event::Bitmap(_))) {
                return Err("画像字幕を読み込めません".into());
            }
            None
        } else {
            Some(sidecar(&path)?)
        };
        let index = self
            .tracks
            .iter()
            .position(|t| t.source == tracks[0].source)
            .unwrap_or(self.count())
            + 1;
        let new: Vec<_> = tracks
            .into_iter()
            .filter(|t| !self.tracks.iter().any(|known| known.source == t.source))
            .collect();
        if self.count() + new.len() > MAX_TRACKS {
            return Err("too many subtitle tracks".into());
        }
        self.tracks.extend(new);
        self.requested = Some(index);
        self.index = index;
        self.overlay.reset();
        self.loader = window
            .is_none()
            .then(|| Loader::start(&self.tracks[index - 1], self.video.clone()));
        self.window = window.unwrap_or_default();
        self.error = None;
        Ok(())
    }

    /// Call even while paused. A changed selection or newly ready window needs a redraw.
    pub fn poll(&mut self, position_us: i64) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.discovery
            && let Ok(tracks) = rx.try_recv()
        {
            self.discovery = None;
            for t in tracks {
                if self.count() < MAX_TRACKS
                    && !self.tracks.iter().any(|old| old.source == t.source)
                {
                    self.tracks.push(t);
                }
            }
            if self.requested.is_some_and(|n| n > self.count()) {
                self.error = Some("no such subtitle track".into());
            }
            self.activate();
            changed = true;
        }
        let Some(loader) = self.loader.as_mut() else {
            return changed;
        };
        match loader.updates.try_recv() {
            Ok(Ok(window)) => {
                self.window = window;
                if self.window.start == 0 && self.window.end == i64::MAX {
                    self.loader = None;
                    return true;
                }
                loader.busy = false;
                changed = true;
            }
            Ok(Err(error)) => {
                self.error = Some(error);
                self.loader = None;
                self.window = Window::default();
                self.index = 0;
                self.overlay.reset();
                return true;
            }
            Err(_) => {}
        }
        let us = position_us.max(0);
        if !loader.busy
            && (us < self.window.start
                || (self.window.end != i64::MAX && us >= self.window.refresh_at))
        {
            loader.busy = loader.requests.send(us).is_ok();
        }
        changed
    }
}

#[cfg(test)]
impl Subtitles {
    // Normal track changes disconnect the loader without waiting for I/O.
    // Tests that immediately remove their files must wait until the worker
    // has dropped the FFmpeg reader. Its last sender is dropped afterwards.
    fn close_before_cleanup(self) {
        if let Some(loader) = self.loader {
            drop(loader.requests);
            loop {
                match loader
                    .updates
                    .recv_timeout(std::time::Duration::from_secs(5))
                {
                    Ok(_) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => panic!("subtitle reader still running"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        process::Command,
        time::{Duration, Instant},
    };

    fn wait(s: &mut Subtitles, us: i64, expected: &str) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            s.poll(us);
            assert_eq!(s.take_error(), None);
            if s.text_at(us) == expected {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "expected {expected:?} at {us} in {:?}",
                s.tracks()
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn sidecar_discovery_overlap_boundaries_and_selection() {
        let dir = std::env::temp_dir().join(format!("vcat sub-selection-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("第2話.SRT"), "1\n00:00:00,000 --> 00:00:05,000\n長い行\n\n2\n00:00:01,000 --> 00:00:02,000\n次の行\n\n3\n00:00:01,000 --> 00:00:03,000\n次の行\n").unwrap();
        fs::write(
            dir.join("第2話.ja.vtt"),
            "WEBVTT\n\n00:00.000 --> 00:02.000\n字幕\n",
        )
        .unwrap();
        let other = dir.join("第2話別.srt");
        fs::write(&other, "1\n00:00:00,000 --> 00:00:01,000\n追加\n").unwrap();
        let mut s = Subtitles::open(&dir.join("第2話.mp4"));
        wait(&mut s, 0, "長い行");
        assert_eq!(s.tracks(), ["第2話.SRT", "第2話.ja.vtt"]);
        assert_eq!(s.index(), 1);
        assert_eq!(s.text_at(-1), "");
        assert_eq!(s.text_at(1_000_000), "長い行\n次の行");
        assert_eq!(s.text_at(2_000_000), "長い行\n次の行");
        assert_eq!(s.text_at(3_000_000), "長い行");
        assert_eq!(s.text_at(5_000_000), "");
        s.select("2").unwrap();
        wait(&mut s, 500_000, "字幕");
        assert!(s.select("0").is_err());
        assert!(s.select("3").is_err());
        assert_eq!(s.index(), 2);
        s.select("off").unwrap();
        assert_eq!(s.index(), 0);
        assert_eq!(s.text_at(0), "");
        s.add(&other).unwrap();
        s.add(&other).unwrap();
        assert!(s.add(&dir.join("absent.srt")).is_err());
        assert_eq!((s.count(), s.index()), (3, 3));
        assert_eq!(s.text_at(0), "追加");
        s.select("auto").unwrap();
        wait(&mut s, 0, "長い行");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn embedded_selection_before_discovery_and_nonsequential_seeks() {
        let dir = std::env::temp_dir().join(format!("vcat sub-worker-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let source = dir.join("source.srt");
        let movie = dir.join("テスト.mkv");
        fs::write(&source, "1\n00:00:00,000 --> 00:00:01,000\n最初\n\n2\n00:00:12,000 --> 00:00:13,000\n中間\n\n3\n00:01:04,000 --> 00:01:07,000\n最後\n").unwrap();
        let ffmpeg = std::env::var_os("FFMPEG_DIR")
            .map(PathBuf::from)
            .or_else(|| dir_ancestors().find(|p| p.is_dir()))
            .map(|p| p.join("bin"))
            .unwrap_or_default()
            .join(format!("ffmpeg{}", std::env::consts::EXE_SUFFIX));
        let res = Command::new(ffmpeg)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=size=32x32:rate=2:duration=68",
                "-i",
            ])
            .arg(&source)
            .args([
                "-c:v",
                "mpeg4",
                "-g",
                "2",
                "-c:s",
                "srt",
                "-metadata:s:s:0",
                "language=jpn",
            ])
            .arg(&movie)
            .output()
            .unwrap();
        assert!(
            res.status.success(),
            "{}",
            String::from_utf8_lossy(&res.stderr)
        );
        let mut s = Subtitles::open(&movie);
        s.select("1").unwrap();
        wait(&mut s, 0, "最初");
        assert!(s.tracks()[0].contains("jpn"));
        wait(&mut s, 12 * SECOND, "中間");
        wait(&mut s, 65 * SECOND, "最後");
        wait(&mut s, 0, "最初");
        s.close_before_cleanup();
        fs::remove_dir_all(dir).unwrap();
    }

    fn dir_ancestors() -> impl Iterator<Item = PathBuf> {
        Path::new(option_env!("CARGO_MANIFEST_DIR").unwrap_or("."))
            .ancestors()
            .map(|p| p.join(".local/ffmpeg-master-latest-win64-lgpl-shared"))
    }
}
