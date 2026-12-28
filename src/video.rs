use std::{
    path::Path,
    time::{Duration, Instant},
};
use vcat_controls::Config;
use vcat_decode::{Decoder, Frame};
use vcat_render::{Picture, Presenter};

use crate::{audio::Audio, history::History};

pub struct Sample {
    pub image: Picture,
    pub us: i64,
    pub duration: i64,
    pub number: Option<u64>,
    repeat: usize,
}

pub struct Movie {
    pub decoder: Decoder,
    pub history: History<Sample>,
    pending: Option<Frame>,
    pub size: (u32, u32),
    pub audio: Option<Audio>,
    clock: Option<(Instant, i64)>,
    // Exact timestamps of the known prefix. No fps-based frame estimates.
    prefix: Vec<i64>,
    next_number: Option<u64>,
    pub cache_hits: usize,
    pub refills: usize,
    pub ended: bool,
}

impl Movie {
    pub fn open(
        path: &Path,
        config: &Config,
        display: &mut Presenter,
        audio_enabled: bool,
    ) -> Result<Self, String> {
        let open = |device| -> Result<_, String> {
            // SAFETY: The presenter outlives the decoder; both run on this thread.
            let mut decoder = unsafe { Decoder::open(path, device)? };
            let first = decoder.next_frame()?.ok_or("No video frames")?;
            Ok((decoder, first))
        };
        let (decoder, first) = if config.hwdec {
            open(display.device()).or_else(|err| {
                eprintln!("Hardware decode unavailable ({err}), retrying on CPU");
                open(std::ptr::null_mut())
            })?
        } else {
            open(std::ptr::null_mut())?
        };
        let mut movie = Self {
            decoder,
            history: History::new(config.frame_limit_mib.saturating_mul(1024 * 1024)),
            pending: None,
            size: (0, 0),
            clock: None,
            audio: None,
            prefix: Vec::new(),
            next_number: Some(1),
            cache_hits: 0,
            refills: 0,
            ended: false,
        };
        movie.append(first, display)?;
        movie.show(display)?;
        if audio_enabled && movie.decoder.has_audio() {
            movie.audio = Audio::open(path)
                .map_err(|e| eprintln!("No audio: {e}"))
                .ok();
            if let Some(audio) = &mut movie.audio {
                audio.set_volume(config.volume, config.muted);
            }
        }
        if config.autoplay {
            movie.play();
        }
        Ok(movie)
    }

    fn number(&mut self, us: i64) -> Option<u64> {
        let n = self.next_number?;
        let idx = (n - 1) as usize;
        if idx == self.prefix.len() {
            self.prefix.push(us);
        } else if self.prefix.get(idx) != Some(&us) {
            self.next_number = None;
            return None;
        }
        self.next_number = Some(n + 1);
        Some(n)
    }

    fn append(&mut self, frame: Frame, display: &mut Presenter) -> Result<(), String> {
        let number = self.number(frame.pts_us);
        let repeat = self
            .history
            .current()
            .filter(|s| s.us == frame.pts_us)
            .map_or(0, |s| s.repeat + 1);
        self.cache(frame, number, repeat, display)
    }

    fn cache(
        &mut self,
        frame: Frame,
        number: Option<u64>,
        repeat: usize,
        display: &mut Presenter,
    ) -> Result<(), String> {
        let mut image = if let Some((texture, index)) = frame.d3d11() {
            // SAFETY: This frame holds the decoder slice until the copy is submitted
            // to the same D3D11 device. The history owns only the independent copy.
            unsafe { display.upload_d3d11(texture, index, frame.width, frame.height)? }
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
        self.size = (frame.width, frame.height);
        let bytes = image.bytes();
        let us = frame.pts_us;
        self.history.append(
            Sample {
                image,
                us,
                duration: frame.duration_us,
                number,
                repeat,
            },
            bytes,
        );
        Ok(())
    }

    pub fn current(&self) -> Option<&Sample> {
        self.history.current()
    }
    pub fn show(&self, display: &mut Presenter) -> Result<(), String> {
        if let Some(s) = self.current() {
            display.show(&s.image)?;
        }
        Ok(())
    }
    pub fn playing(&self) -> bool {
        self.clock.is_some()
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
        let Some(sample) = self.current() else {
            return;
        };
        let pos = sample.us;
        if let Some(a) = &mut self.audio
            && let Err(err) = a.start(pos)
        {
            eprintln!("Audio unavailable: {err}");
            self.audio = None;
        }
        self.clock = Some((Instant::now(), pos));
    }

    fn position(&mut self) -> i64 {
        let (at, us) = self.clock.expect("playback clock");
        if let Some(a) = &mut self.audio {
            match a.pump() {
                Ok(Some(pos)) => {
                    self.clock = Some((Instant::now(), pos));
                    return pos;
                }
                Ok(None) => (),
                Err(err) => {
                    eprintln!("Audio device error: {err}");
                    self.audio = None;
                }
            }
        }
        us + at.elapsed().as_micros() as i64
    }

    /// Refill from a random access point, decoding in presentation order.
    /// For reverse, stop *before* the current (PTS, occurrence) and save that
    /// frame as the next one. Forward playback can then reuse this decoder.
    fn refill(
        &mut self,
        target: i64,
        before: Option<usize>,
        display: &mut Presenter,
    ) -> Result<(), String> {
        self.refills += 1;
        let keep_previous = self.history.can_keep_previous();
        let mut start = if before.is_some() {
            target.saturating_sub(1).max(0)
        } else {
            target
        };
        loop {
            self.pending = None;
            self.decoder.seek(start)?;
            self.history.clear();
            let mut repeat = 0;
            let mut previous = None;
            let mut distant = None;
            while let Some(frame) = self.decoder.next_frame()? {
                let us = frame.pts_us;
                if previous.is_none() {
                    let idx = self.prefix.partition_point(|&t| t < us);
                    self.next_number =
                        (self.prefix.get(idx) == Some(&us)).then_some(idx as u64 + 1);
                }
                repeat = if previous == Some(us) { repeat + 1 } else { 0 };
                previous = Some(us);
                if before.is_some_and(|n| us > target || (us == target && repeat >= n)) {
                    self.pending = Some(frame);
                    break;
                }
                // Skip transfers during the distant part of the preroll. Keep
                // at least the direct predecessor even for sparse VFR streams.
                let number = self.number(us);
                if us < target.saturating_sub(500_000)
                    || (!keep_previous && (before.is_some() || us < target))
                {
                    distant = Some((frame, number, repeat));
                    continue;
                }
                distant = None;
                self.cache(frame, number, repeat, display)?;
                if before.is_none() && us >= target {
                    break;
                }
            }
            if let Some((frame, number, repeat)) = distant {
                self.cache(frame, number, repeat, display)?;
            }
            if self.current().is_some() {
                break;
            }
            if start == 0 {
                if let Some(frame) = self.pending.take() {
                    self.append(frame, display)?;
                    break;
                }
                return Err("No video frames at seek position".into());
            }
            start = 0;
        }
        self.show(display)
    }

    pub fn seek(&mut self, us: i64, display: &mut Presenter) -> Result<(), String> {
        let playing = self.playing();
        self.ended = false;
        self.pause();
        let target = us.max(0).min(
            self.decoder
                .duration_us()
                .map_or(i64::MAX, |d| (d - 1).max(0)),
        );
        self.refill(target, None, display)?;
        if playing {
            self.play();
        }
        Ok(())
    }

    pub fn step(&mut self, delta: i32, display: &mut Presenter) -> Result<(), String> {
        self.pause();
        self.ended = false;
        let back = delta < 0;
        for _ in 0..delta.unsigned_abs() {
            if self.history.advance(back) {
                self.cache_hits += 1;
            } else if back {
                let Some(s) = self.current() else { break };
                if s.number == Some(1) {
                    break;
                }
                self.refill(s.us, Some(s.repeat), display)?;
                continue;
            } else if let Some(frame) = self.take_next()? {
                self.append(frame, display)?;
            } else {
                break;
            }
            self.show(display)?;
        }
        Ok(())
    }

    fn take_next(&mut self) -> Result<Option<Frame>, String> {
        if self.pending.is_some() {
            Ok(self.pending.take())
        } else {
            self.decoder.next_frame()
        }
    }

    /// Returns the time until the next video update, or None at end of stream.
    pub fn tick(&mut self, display: &mut Presenter) -> Result<Option<Duration>, String> {
        let now = self.position();
        if self.history.at_end() && self.pending.is_none() {
            self.pending = self.decoder.next_frame()?;
        }
        let next_pts = if self.history.at_end() {
            self.pending.as_ref().map(|f| f.pts_us)
        } else {
            self.history.next().map(|s| s.us)
        };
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
            return Ok(Some(Duration::from_micros((next - now) as u64)));
        }
        if !self.history.advance(false) {
            let frame = self.pending.take().expect("queued frame");
            self.append(frame, display)?;
        }
        if let Some(s) = self.current() {
            self.history.trim(s.image.bytes().saturating_mul(2));
        }
        self.show(display)?;
        Ok(Some(Duration::ZERO))
    }
}
