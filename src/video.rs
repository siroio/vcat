use std::{
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use vcat_controls::{Config, Track};
use vcat_decode::{CheckedSeek, Decoder, Frame, Source};
use vcat_render::{Delivery, Picture, Presenter};
#[cfg(windows)]
use windows::{Win32::Graphics::Direct3D11::ID3D11Device, core::Interface};

use crate::{
    audio::{Audio, AudioError},
    frame_index::FrameIndex,
    history::History,
};

mod companion;
mod reverse;
#[cfg(test)]
mod tests;
use reverse::Reverse;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Stamp {
    us: i64,
    repeat: usize,
}

impl Stamp {
    fn next(previous: Option<Self>, us: i64) -> Self {
        let repeat = previous.filter(|p| p.us == us).map_or(0, |p| p.repeat + 1);
        Self { us, repeat }
    }
}

// Only a paused jump can retain disposable decoder outputs. A saved
// position exactly on a checked key can prepare the previous GOP while idle.
#[derive(Clone, Copy)]
enum Refill<'a> {
    Playback,
    Resume,
    Inspect(Option<&'a FrameIndex>),
    Before,
}

pub struct Sample {
    pub image: Picture,
    pub us: i64,
    pub duration: i64,
    pub number: Option<u64>,
    pub transfer: i32,
    #[cfg(all(test, windows))]
    pruned: bool,
    repeat: usize,
}

impl Sample {
    /// Zero-based occurrence within consecutive pictures sharing the same PTS.
    pub fn occurrence(&self) -> usize {
        self.repeat
    }

    fn stamp(&self) -> Stamp {
        Stamp {
            us: self.us,
            repeat: self.occurrence(),
        }
    }
}

pub struct Movie {
    pub companion: Option<Box<companion::Companion>>,
    pub comparison_error: Option<String>,
    pub decoder: Decoder,
    pub history: History<Sample>,
    pending: Option<Frame>,
    pub size: (u32, u32),
    pub audio: Option<Audio>,
    pub retry_output: bool,
    pub review_mode: bool,
    pub audio_tracks: Arc<[String]>,
    speed: f64,
    audio_offset: i64,
    clock: Option<(Instant, i64)>,
    // Exact timestamps of the known prefix. No fps-based frame estimates.
    prefix: Vec<i64>,
    next_number: Option<u64>,
    reverse: Reverse,
    pub cache_hits: usize,
    pub refills: usize,
    pub prerolls: usize,
    pub preroll_hits: usize,
    pub ended: bool,
}

impl Movie {
    pub fn open(path: &Path, config: &Config, display: &mut Presenter) -> Result<Self, String> {
        let (decoder, first) = Self::read_first(path, config, display.decoder_device())?;
        Self::from_first(decoder, first, config, None, display)
    }

    /// Only failures up to the first decoded picture can be skipped by the
    /// playlist. A failed GPU upload/present is not a broken media file.
    pub fn read_first(
        path: &Path,
        config: &Config,
        #[cfg(windows)] device: &ID3D11Device,
        #[cfg(target_os = "macos")] device: *mut std::ffi::c_void,
    ) -> Result<(Decoder, Frame), String> {
        Self::decode_first(Source::probe(path)?, config, device)
    }

    pub fn decode_first(
        source: Source<'_>,
        config: &Config,
        #[cfg(windows)] device: &ID3D11Device,
        #[cfg(target_os = "macos")] device: *mut std::ffi::c_void,
    ) -> Result<(Decoder, Frame), String> {
        let path = source.path();
        let hardware = if config.video_decoders.is_empty() {
            config.hwdec
        } else {
            match config.decoder(false, source.video_codec().unwrap_or_default()) {
                "auto" => config.hwdec,
                "gpu" => true,
                _ => false,
            }
        };
        let open = |source: Source<'_>, device| -> Result<_, String> {
            // SAFETY: The device is borrowed throughout open. FFmpeg retains
            // its own reference before returning a hardware decoder.
            let mut decoder = unsafe {
                source.video_with_options(device, &config.video_decoders, config.options.threads)?
            };
            let first = decoder
                .next_frame()
                .map_err(|e| format!("{}: {e}", path.display()))?
                .ok_or_else(|| format!("{}: No video frames", path.display()))?;
            Ok((decoder, first))
        };
        if hardware {
            #[cfg(windows)]
            let device = device.as_raw();
            open(source, device).or_else(|err| {
                diagnostic!("Hardware decode unavailable ({err}), retrying on CPU");
                open(Source::probe(path)?, std::ptr::null_mut())
            })
        } else {
            open(source, std::ptr::null_mut())
        }
    }

    fn prepare(
        decoder: Decoder,
        first: Frame,
        config: &Config,
        display: &mut Presenter,
    ) -> Result<Self, String> {
        let audio_tracks = decoder.audio_tracks().into();
        let mut movie = Self {
            companion: None,
            comparison_error: None,
            audio_tracks,
            speed: f64::from(config.speed) / 100.,
            audio_offset: i64::from(config.audio_delay) * 1000,
            decoder,
            history: History::new(config.frame_limit_mib.saturating_mul(1024 * 1024)),
            pending: None,
            size: (0, 0),
            clock: None,
            review_mode: false,
            audio: None,
            retry_output: false,
            prefix: Vec::new(),
            next_number: Some(1),
            reverse: Reverse::default(),
            cache_hits: 0,
            refills: 0,
            prerolls: 0,
            preroll_hits: 0,
            ended: false,
        };
        movie.append(first, display)?;
        Ok(movie)
    }

    pub fn from_first(
        decoder: Decoder,
        first: Frame,
        config: &Config,
        saved: Option<i64>,
        display: &mut Presenter,
    ) -> Result<Self, String> {
        let mut movie = Self::prepare(decoder, first, config, display)?;
        // Establish the image layout and prefix with frame one, but only
        // submit the picture selected by a valid resume position.
        if let Some(pos) = saved.filter(|&us| movie.decoder.duration_us().is_none_or(|d| us < d)) {
            if let Err(e) = movie.restore_position(pos, display) {
                diagnostic!("Resume: {e}");
                movie.seek(0, display)?;
            }
        } else {
            movie.show(display)?;
        }
        Ok(movie)
    }

    /// Stage only the current picture. Neither a missing implementation nor a
    /// failed seek should tear down the old decoder or briefly show frame one.
    pub fn switch_decoder(
        &mut self,
        path: &Path,
        config: &Config,
        display: &mut Presenter,
    ) -> Result<(), String> {
        let current = self.current().ok_or("no current picture")?;
        let (target, number) = (current.stamp(), current.number);
        let (decoder, first) = Self::read_first(path, config, display.decoder_device())?;
        let mut next = Self::prepare(decoder, first, config, display)?;
        // The old history stays alive until commit. Do not allocate another history.
        next.set_history_budget(0);
        if next.current().map(Sample::stamp) != Some(target) {
            next.refill(target, Refill::Playback, number, display)?;
            if next.current().map(Sample::stamp) != Some(target) {
                return Err("切り替え先で現在のコマを復元できませんでした".into());
            }
        }
        next.show(display)?;
        next.audio = self.audio.take();
        next.speed = self.speed;
        next.audio_offset = self.audio_offset;
        next.retry_output = self.retry_output;
        next.ended = self.ended;
        next.review_mode = self.review_mode;
        next.companion = self.companion.take();
        next.comparison_error = self.comparison_error.take();
        *self = next;
        Ok(())
    }

    /// Open the replacement before stopping a working track. A saved track
    /// number that does not exist in the next file falls back to its default.
    pub fn configure_audio(
        &mut self,
        path: &Path,
        config: &Config,
        enabled: bool,
        explicit_track: bool,
    ) -> Result<(), String> {
        let track = match config.audio_track {
            Track::Number(n) if n <= self.audio_tracks.len() => Some(n),
            Track::Number(_) if explicit_track => return Err("audio track out of range".into()),
            _ => None,
        };
        let speed = f64::from(config.speed) / 100.;
        let mut retry_output = false;
        let mut audio =
            if enabled && !self.audio_tracks.is_empty() && config.audio_track != Track::Off {
                match Audio::open_configured(path, track, speed, config) {
                    Ok(a) => Some(a),
                    Err(e) if explicit_track || self.audio.is_some() => return Err(e.to_string()),
                    Err(e) => {
                        retry_output = matches!(e, AudioError::Device(_));
                        diagnostic!("Audio unavailable: {e}");
                        None
                    }
                }
            } else {
                None
            };
        let offset = i64::from(config.audio_delay) * 1000;
        if self.playing() {
            let pos = self.media_time();
            if let Some(output) = &mut audio {
                output
                    .start(pos.saturating_sub(offset))
                    .map_err(|e| e.to_string())?;
            }
            self.clock = Some((Instant::now(), pos));
        }
        self.audio = audio;
        self.retry_output = retry_output;
        self.speed = speed;
        self.audio_offset = offset;
        Ok(())
    }

    pub fn known_time(&self, number: u64) -> Option<i64> {
        let idx = usize::try_from(number.checked_sub(1)?).ok()?;
        self.prefix.get(idx).copied()
    }

    fn known_stamp(&self, number: u64) -> Option<Stamp> {
        let us = self.known_time(number)?;
        let first = self.prefix.partition_point(|&t| t < us);
        let repeat = (number as usize - 1).checked_sub(first)?;
        Some(Stamp { us, repeat })
    }

    fn known_number(&self, stamp: Stamp) -> Option<u64> {
        let first = self.prefix.partition_point(|&t| t < stamp.us);
        let idx = first.checked_add(stamp.repeat)?;
        (self.prefix.get(idx) == Some(&stamp.us)).then(|| idx as u64 + 1)
    }

    /// An external index can identify a window even when the earlier part of
    /// the file hasn't been decoded here. Never fill that gap with estimates.
    fn seed_tail(&mut self, number: u64) {
        for (s, n) in self.history.newest_first().zip((1..=number).rev()) {
            s.number = Some(n);
        }
        self.next_number = number.checked_add(1);
    }

    /// Apply a verified index lookup to the whole contiguous window. A stale
    /// result must not overwrite an identified frame or contradict the prefix.
    pub fn identify_current(&mut self, number: u64) {
        let Some(current) = self.current().filter(|s| s.number.is_none()) else {
            return;
        };
        if number <= self.history.before() as u64
            || number <= current.repeat as u64
            || self
                .known_stamp(number)
                .is_some_and(|s| s != current.stamp())
        {
            return;
        }
        if let Some(tail) = number.checked_add(self.history.after() as u64) {
            self.seed_tail(tail);
        }
    }

    fn number(&mut self, us: i64) -> Option<u64> {
        let n = self.next_number?;
        let idx = (n - 1) as usize;
        if idx == self.prefix.len() {
            self.prefix.push(us);
        } else if idx < self.prefix.len() && self.prefix[idx] != us {
            self.next_number = None;
            return None;
        }
        self.next_number = n.checked_add(1);
        Some(n)
    }

    fn append(&mut self, frame: Frame, display: &mut Presenter) -> Result<(), String> {
        let number = self.number(frame.pts_us);
        let stamp = Stamp::next(self.current().map(Sample::stamp), frame.pts_us);
        self.cache(frame, number, stamp.repeat, display)
    }

    fn cache(
        &mut self,
        frame: Frame,
        number: Option<u64>,
        repeat: usize,
        display: &mut Presenter,
    ) -> Result<(), String> {
        self.size = (frame.width, frame.height);
        let sample = Self::upload(&frame, number, repeat, display)?;
        let bytes = sample.image.bytes();
        self.history.append(sample, bytes);
        self.reverse.validate_lead(
            self.history.first().unwrap().stamp(),
            self.decoder.rewind_slots(),
        );
        if self.playing() {
            self.remember_played(frame, display);
        }
        Ok(())
    }

    fn upload(
        frame: &Frame,
        number: Option<u64>,
        repeat: usize,
        display: &mut Presenter,
    ) -> Result<Sample, String> {
        #[cfg(windows)]
        let surface = frame.d3d11();
        #[cfg(target_os = "macos")]
        let surface = frame.videotoolbox();
        let mut image = if let Some(surface) = surface {
            // SAFETY: the frame holds the D3D11 slice until the GPU copy is submitted.
            #[cfg(windows)]
            unsafe {
                display.upload_d3d11(surface.0, surface.1, frame.width, frame.height)?
            }
            // SAFETY: the renderer retains the pixel buffer while the frame is still alive.
            #[cfg(target_os = "macos")]
            unsafe {
                display.upload_videotoolbox(surface, frame.width, frame.height)?
            }
        } else if let Some(bytes) = frame.rgb10() {
            display.upload_rgb10(bytes, frame.width, frame.height)?
        } else {
            display.upload_bgra(
                frame.bgra().ok_or("No decoded pixels")?,
                frame.width,
                frame.height,
            )?
        };
        image.set_video_info(
            frame.color_space,
            frame.color_range,
            frame.sar_num,
            frame.sar_den,
        );
        image.set_hdr_info(frame.color_trc, frame.color_primaries, frame.peak_nits);
        Ok(Sample {
            transfer: frame.color_trc,
            #[cfg(all(test, windows))]
            pruned: frame.pruned_prefix(),
            image,
            us: frame.pts_us,
            duration: frame.duration_us,
            number,
            repeat,
        })
    }

    pub fn current(&self) -> Option<&Sample> {
        self.history.current()
    }
    pub fn show(&mut self, display: &mut Presenter) -> Result<(), String> {
        self.draw(display, Delivery::Latest)
    }
    fn draw(&mut self, display: &mut Presenter, delivery: Delivery) -> Result<(), String> {
        if self.companion.is_some() {
            self.sync_comparison(display)?;
        }
        if let Some(s) = self.current() {
            display.show_with(&s.image, delivery)?;
        }
        Ok(())
    }
    pub fn playing(&self) -> bool {
        self.clock.is_some()
    }
    pub fn media_time(&self) -> i64 {
        match self.clock {
            Some((at, us)) => {
                us.saturating_add((at.elapsed().as_secs_f64() * 1e6 * self.speed) as i64)
            }
            None => self.current().map_or(0, |s| s.us),
        }
    }
    pub fn pause(&mut self) {
        self.clock = None;
        if let Some(a) = &mut self.audio {
            a.stop();
        }
    }
    pub fn play(&mut self) {
        if self.playing() {
            return;
        }
        self.stop_reversing();
        let Some(sample) = self.current() else {
            return;
        };
        let pos = sample.us;
        if let Some(a) = &mut self.audio
            && let Err(err) = a.start(pos.saturating_sub(self.audio_offset))
        {
            diagnostic!("Audio unavailable: {err}");
            self.retry_output = matches!(err, AudioError::Device(_));
            self.audio = None;
        }
        self.clock = Some((Instant::now(), pos));
    }

    fn position(&mut self) -> i64 {
        let (at, us) = self.clock.expect("playback clock");
        if let Some(a) = &mut self.audio {
            match a.pump() {
                Ok(Some(pos)) => {
                    let pos = pos.saturating_add(self.audio_offset);
                    self.clock = Some((Instant::now(), pos));
                    return pos;
                }
                Ok(None) => (),
                Err(err) => {
                    diagnostic!("Audio device error: {err}");
                    self.retry_output = matches!(err, AudioError::Device(_));
                    self.audio = None;
                }
            }
        }
        us.saturating_add((at.elapsed().as_secs_f64() * 1e6 * self.speed) as i64)
    }

    /// Only the transfer cutoff may use a nominal rate. The target is always
    /// matched against presentation timestamps and the order of equal PTS.
    fn keep_from(&self, target: Stamp, number: Option<u64>, count: usize) -> Stamp {
        // Bound speculative work even for tiny pictures and very large budgets.
        let count = count.min(128);
        if count == 0 {
            return target;
        }
        if let Some(stamp) =
            number.and_then(|n| self.known_stamp(n.saturating_sub(count as u64).max(1)))
        {
            return stamp;
        }
        // Equal timestamps still use separate history entries. These
        // neighbours are known even after a seek without a frame index.
        if count <= target.repeat {
            return Stamp {
                us: target.us,
                repeat: target.repeat - count,
            };
        }
        let count = count - target.repeat;
        let window = (count as f64 * 1e6 / self.decoder.fps()).ceil() as i64;
        Stamp {
            us: target.us.saturating_sub(window),
            repeat: 0,
        }
    }

    /// Reverse stops before the anchor, keeping its frame for forward playback.
    /// A normal seek lands on or immediately after the requested timestamp.
    fn refill(
        &mut self,
        target: Stamp,
        kind: Refill<'_>,
        number: Option<u64>,
        display: &mut Presenter,
    ) -> Result<(), String> {
        self.refills += 1;
        self.reverse = Reverse::default();
        let capacity = self.history.capacity();
        let before = matches!(kind, Refill::Before);
        let (mut slots, long_jump) = match kind {
            Refill::Playback | Refill::Resume => (0, false),
            Refill::Before => (self.rewind_slots(display), false),
            Refill::Inspect(_) => self.jump_window(display, target.us, number.is_some()),
        };
        // A frame-number jump already paid for a presentation index. Use it
        // only when it covers this exact request, including the occurrence.
        let index = match (kind, number) {
            (Refill::Inspect(Some(map)), Some(n))
                if map.time(n) == Some((target.us, target.repeat)) =>
            {
                Some(map)
            }
            _ => None,
        };
        let keep_from = self.keep_from(target, number, capacity + usize::from(before));
        // An index can point to a later keyframe with the same PTS. Start
        // before that group to count occurrences from its first picture.
        let known_unique = !before
            && target.repeat == 0
            && self
                .known_number(target)
                .and_then(|n| self.known_time(n + 1))
                .is_some_and(|next| next > target.us);
        let mut start = if known_unique {
            target.us
        } else {
            (if before { keep_from.us } else { target.us }).saturating_sub(1)
        }
        .max(0);
        // A jump deep into a long GOP can skip non-reference
        // pictures before the history window. Leave a further guard beyond
        // the borrowed outputs. Numbered jumps need a complete index to the
        // target so the entire retained tail can be checked against it.
        let inspect = long_jump && slots > 0 && target.repeat == 0;
        let resume = matches!(kind, Refill::Resume)
            && !known_unique
            && self.decoder.hardware()
            && self.near_long_gop(target.us);
        let mut exact_key = None;
        let mut check = resume || inspect;
        let mut recycle = inspect && slots > self.decoder.step_slots();
        let mut prune_before = if (resume && self.long_prunable_seek(target.us))
            || (inspect && self.decoder.can_prune() && (number.is_none() || index.is_some()))
        {
            self.keep_from(target, None, capacity + slots + 7).us
        } else {
            0
        };
        let mut expected = index
            .filter(|_| prune_before > 0)
            .map(|map| map.starting_at(prune_before));
        'seek: loop {
            let mut cutoff = 0;
            let mut duration = 0;
            self.pending = None;
            let checked_key = if std::mem::take(&mut check) {
                // A partial index verifies earlier pictures, but may end
                // at the requested keyframe. Ask the demuxer only about
                // that timestamp. Matroska may load its cues at this seek.
                let checked = if index.is_some() {
                    self.decoder.seek_checked(start, target.us..=target.us, 0)?
                } else {
                    // Also check a key that fits in the borrowed part of
                    // the window, just before the uploaded history.
                    let first = self.keep_from(target, number, capacity + slots);
                    self.decoder
                        .seek_checked(start, first.us..=target.us, prune_before)?
                };
                match checked {
                    CheckedSeek::Exact(frame) => {
                        self.history.clear();
                        self.next_number = self.known_number(target);
                        self.append(frame, display)?;
                        exact_key = Some(target);
                        break;
                    }
                    CheckedSeek::Start(key) => {
                        if index.is_none() {
                            prune_before = 0;
                        }
                        key
                    }
                    CheckedSeek::Prune => None,
                }
            } else {
                self.decoder.seek(start)?;
                None
            };
            self.history.clear();
            let mut previous = None;
            let mut distant: Option<(Frame, Option<u64>, usize)> = None;
            let mut partial = None;
            loop {
                let frame = if recycle || cutoff > 0 {
                    let Some(frame) =
                        self.guarded_dependency(previous, cutoff, duration, &mut expected)
                    else {
                        // Retry once without skipped pictures or borrowed
                        // outputs, including on decoder pool pressure.
                        self.reverse = Reverse::default();
                        recycle = false;
                        slots = 0;
                        prune_before = 0;
                        continue 'seek;
                    };
                    frame
                } else if let Some(frame) = self.decoder.next_frame()? {
                    frame
                } else {
                    break;
                };
                let stamp = Stamp::next(previous, frame.pts_us);
                duration = frame.duration_us;
                // The pruned scan can submit pictures much faster than the
                // video engine consumes them. Bound the driver's temporary
                // queue as we already do during a sustained rewind.
                if frame.pruned_prefix() {
                    // Do not extend the sequential prefix across a skipped
                    // picture, even when the seek started at frame one.
                    self.next_number = None;
                    while !display.reserve_decode() {
                        std::thread::sleep(Duration::from_micros(350));
                    }
                }
                if previous.is_none() && start > 0 && stamp.us > 0 && stamp.us < target.us {
                    // The first keyframe may start partway through a PTS
                    // group. Don't extend the prefix from a guessed ordinal.
                    self.next_number = None;
                    let verified = if let Some(map) = index {
                        map.unique(stamp.us) && frame.is_clean_keyframe()
                    } else {
                        checked_key.as_ref().is_some_and(|key| key.matches(&frame))
                    };
                    if !verified {
                        partial = Some(stamp.us);
                    }
                } else if cutoff == 0
                    && (previous.is_none()
                        || previous
                            .is_some_and(|prev| partial == Some(prev.us) && prev.us != stamp.us))
                {
                    self.next_number = self.known_number(stamp);
                }
                if previous.is_none()
                    && start > 0
                    && stamp.us < prune_before
                    && (index.is_some()
                        || (stamp.us == 0 && self.prefix.len() == 1)
                        || (stamp.us > 0 && self.prefix.last().is_none_or(|p| *p < stamp.us)))
                {
                    cutoff = std::mem::take(&mut prune_before);
                }
                previous = Some(stamp);
                if before && stamp >= target {
                    self.pending = Some(frame);
                    break;
                }
                if let Some(prior) = distant.take()
                    && partial != Some(prior.0.pts_us)
                    && slots > 0
                    && (cutoff == 0 || prior.0.pts_us >= cutoff)
                {
                    let available = if recycle {
                        self.decoder.rewind_slots()
                    } else {
                        self.decoder.step_slots()
                    };
                    self.reverse.defer(prior, stamp, slots.min(available));
                }
                let n = self.number(stamp.us);
                if stamp < target
                    && (capacity == 0 || stamp < keep_from || partial == Some(stamp.us))
                {
                    // Keep the nearest predecessor even for sparse VFR files.
                    distant = Some((frame, n, stamp.repeat));
                    continue;
                }
                self.cache(frame, n, stamp.repeat, display)?;
                if stamp >= target {
                    break;
                }
            }
            if let Some((frame, n, repeat)) = distant {
                if before && partial == Some(frame.pts_us) && frame.pts_us <= start {
                    // Sparse VFR can put the only predecessor before our
                    // cutoff. Its first keyframe may be a later occurrence.
                    start = frame.pts_us - 1;
                    continue;
                }
                self.cache(frame, n, repeat, display)?;
            }
            if self.current().is_some() {
                break;
            }
            if start == 0 {
                if let Some(frame) = self.pending.take() {
                    self.append(frame, display)?;
                    return Ok(());
                }
                return Err("No video frames at seek position".into());
            }
            start = 0;
        }
        if before {
            if let Some(n) = number.filter(|n| *n > 1) {
                self.seed_tail(n - 1);
            }
        } else if number.is_some() || target.repeat != 0 {
            if self.current().map(Sample::stamp) != Some(target) {
                return Err("Requested frame not found at this timestamp".into());
            }
            if let Some(n) = number {
                self.seed_tail(n);
            }
        }
        if inspect || exact_key.is_some() {
            self.prime_boundary(display, exact_key);
        }
        Ok(())
    }

    pub fn seek(&mut self, us: i64, display: &mut Presenter) -> Result<(), String> {
        self.seek_occurrence(us, 0, None, display)
    }

    pub fn restore_position(&mut self, us: i64, display: &mut Presenter) -> Result<(), String> {
        self.seek_to(us, 0, None, Refill::Resume, display)
    }

    pub fn seek_occurrence(
        &mut self,
        us: i64,
        repeat: usize,
        number: Option<u64>,
        display: &mut Presenter,
    ) -> Result<(), String> {
        self.seek_with_index(us, repeat, number, None, display)
    }

    pub fn seek_with_index(
        &mut self,
        us: i64,
        repeat: usize,
        number: Option<u64>,
        index: Option<&FrameIndex>,
        display: &mut Presenter,
    ) -> Result<(), String> {
        let kind = if self.playing() {
            Refill::Playback
        } else {
            Refill::Inspect(index)
        };
        self.seek_to(us, repeat, number, kind, display)
    }

    fn seek_to(
        &mut self,
        us: i64,
        repeat: usize,
        number: Option<u64>,
        kind: Refill<'_>,
        display: &mut Presenter,
    ) -> Result<(), String> {
        if number.is_some_and(|n| n == 0 || n <= repeat as u64) {
            return Err("Invalid one-based frame number".into());
        }
        let us = if number.is_none() && repeat == 0 {
            us.max(0).min(
                self.decoder
                    .duration_us()
                    .map_or(i64::MAX, |d| (d - 1).max(0)),
            )
        } else {
            us
        };
        let target = Stamp { us, repeat };
        if number
            .and_then(|n| self.known_stamp(n))
            .is_some_and(|stamp| stamp != target)
        {
            return Err("Frame number does not match this timestamp".into());
        }
        let playing = self.playing();
        self.ended = false;
        self.pause();
        if self
            .history
            .select(|s| s.stamp() == target && number.zip(s.number).is_none_or(|(a, b)| a == b))
        {
            self.stop_reversing();
            if let Some(n) = number {
                self.identify_current(n);
            }
            self.cache_hits += 1;
        } else {
            self.refill(target, kind, number, display)?;
        }
        self.show(display)?;
        if playing {
            self.play();
        }
        Ok(())
    }

    pub fn step_at(
        &mut self,
        delta: i32,
        display: &mut Presenter,
        not_before: Option<Instant>,
    ) -> Result<(), String> {
        self.pause();
        self.ended = false;
        let count = delta.unsigned_abs() as usize;
        if delta < 0 {
            self.step_back(count, display)?;
        } else {
            self.stop_reversing();
            self.step_forward(count, display)?;
        }
        // A multi-frame command has exactly one visible destination.
        let delivery = if delta == -1 {
            Delivery::Ordered { not_before }
        } else {
            Delivery::Latest
        };
        self.draw(display, delivery)
    }

    fn step_forward(&mut self, mut count: usize, display: &mut Presenter) -> Result<(), String> {
        while count > 0 && self.history.advance(false) {
            self.cache_hits += 1;
            count -= 1;
        }
        let capacity = self.history.capacity();
        let slots = if count > capacity.saturating_add(1) {
            // Estimate only how many existing outputs to keep. The loop
            // below still advances one decoded picture at a time.
            let from = self.current().map_or(0, |s| s.us);
            let span = (count as f64 * 1e6 / self.decoder.fps()).round() as i64;
            self.jump_window(display, from.saturating_add(span), true)
                .0
                .min(self.decoder.step_slots())
        } else {
            0
        };
        let mut previous = self.current().map(Sample::stamp);
        let mut skipped = None;
        while count > 0 {
            let Some(frame) = self.take_next()? else {
                break;
            };
            let stamp = Stamp::next(previous, frame.pts_us);
            previous = Some(stamp);
            let number = self.number(stamp.us);
            count -= 1;
            // Decode dependencies, but don't upload pictures that would be
            // evicted by the same command. Retain the last one in case of EOF.
            if count > capacity {
                if let Some(prior) = skipped.replace((frame, number, stamp.repeat))
                    && count <= capacity.saturating_add(slots)
                {
                    self.reverse
                        .defer(prior, stamp, slots.min(self.decoder.step_slots()));
                }
            } else {
                if let Some(prior) = skipped.take() {
                    self.reverse
                        .defer(prior, stamp, slots.min(self.decoder.step_slots()));
                    self.history.clear();
                }
                self.cache(frame, number, stamp.repeat, display)?;
            }
        }
        if let Some((frame, number, repeat)) = skipped {
            self.history.clear();
            self.cache(frame, number, repeat, display)?;
        }
        Ok(())
    }

    fn take_next(&mut self) -> Result<Option<Frame>, String> {
        if self.pending.is_some() {
            return Ok(self.pending.take());
        }
        self.align_decoder()?;
        self.decoder.next_frame_recycling(&mut self.reverse.played)
    }

    /// Returns the time until the next video update, or None at end of stream.
    pub fn tick(
        &mut self,
        display: &mut Presenter,
        region: Option<(i64, i64)>,
    ) -> Result<Option<Duration>, String> {
        let now = self.position();
        if let Some((a, b)) = region
            && (now >= b || self.current().is_some_and(|s| s.us < a || s.us >= b))
        {
            self.seek(a, display)?;
            if self.current().is_none_or(|sample| sample.us >= b) {
                return Err("区間内に表示できるコマがありません".into());
            }
            return Ok(Some(Duration::ZERO));
        }
        if self.history.at_end() && self.pending.is_none() {
            self.pending = self.take_next()?;
        }
        let next_pts = if self.history.at_end() {
            self.pending.as_ref().map(|f| f.pts_us)
        } else {
            self.history.next().map(|s| s.us)
        };
        // B is exclusive: wake for a loop boundary even if no frame starts
        // exactly at B, and do not flash the first frame outside the region.
        if let Some((_, b)) = region
            && next_pts.is_none_or(|t| t >= b)
        {
            return Ok(Some(Duration::from_micros(
                (b.saturating_sub(now) as f64 / self.speed).ceil() as u64,
            )));
        }
        let Some(next) = next_pts else {
            if let Some(s) = self.current()
                && now < s.us.saturating_add(s.duration.max(1))
            {
                return Ok(Some(Duration::from_millis(3)));
            }
            self.pause();
            self.ended = true;
            return Ok(None);
        };
        if next > now {
            return Ok(Some(Duration::from_micros(
                (next.saturating_sub(now) as f64 / self.speed).ceil() as u64,
            )));
        }
        if !self.history.advance(false) {
            // Release the oldest picture immediately before the upload. It
            // can still be displayed if the user reverses between ticks.
            if !self.review_mode
                && let Some(s) = self.current()
            {
                let prior = if self.reverse.holds_played() { 0 } else { 2 };
                self.history.trim(s.image.bytes().saturating_mul(prior));
            }
            let frame = self.pending.take().expect("queued frame");
            self.append(frame, display)?;
        }
        if let Some(s) = self.current() {
            // During review keep a short runway for reversing over long GOPs.
            // History::append already applied the byte and GPU-pressure limits.
            let keep = if self.review_mode {
                reverse::LOOKAHEAD
            } else if self.reverse.holds_played() {
                1
            } else if self.companion.is_none() && self.decoder.hardware() && s.image.recyclable() {
                // One current, two prior, and the next upload surface.
                3
            } else {
                2
            };
            self.history.trim(s.image.bytes().saturating_mul(keep));
        }
        self.show(display)?;
        Ok(Some(Duration::ZERO))
    }
}
