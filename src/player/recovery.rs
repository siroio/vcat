//! Recover the video layer and the audio stream independently. A failed
//! device must never be interpreted as EOF or advance the playlist.
use super::{Movie, Player, Presenter, Preview, Track};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Recovery {
    attempts: u8,
    last_reset: Option<Instant>,
    resume: bool,
    audio_check: Option<Instant>,
    failures: u8,
}

impl Recovery {
    pub(super) fn cancel_resume(&mut self) {
        self.resume = false;
    }

    fn begin_reset(&mut self, playing: bool) -> bool {
        // The caller must pause even during the cooldown after a previous
        // success. Carry that intent across the pause until a user intervenes.
        self.resume |= playing;
        if let Some(last) = self.last_reset {
            if last.elapsed() < Duration::from_secs(1) {
                return false;
            }
            if last.elapsed() >= Duration::from_secs(30) && self.attempts < 3 {
                self.attempts = 0;
            }
        }
        if self.attempts >= 3 {
            return false;
        }
        self.attempts += 1;
        self.last_reset = Some(Instant::now());
        true
    }
}

impl Player {
    pub(super) fn poll_devices(&mut self) {
        if self.display.as_ref().is_some_and(Presenter::device_lost) {
            self.recover_display();
            return;
        }
        if self
            .recovery
            .last_reset
            .is_some_and(|t| t.elapsed() > Duration::from_secs(30))
        {
            self.recovery.attempts = 0;
            self.recovery.last_reset = None;
        }
        self.check_audio();
    }

    pub(super) fn recover_display(&mut self) {
        let Some(movie) = &mut self.movie else { return };
        if !self.recovery.begin_reset(movie.playing()) {
            movie.pause();
            return;
        }
        movie.pause();
        match self.replace_display() {
            Ok(()) => {
                self.recovery.resume = false;
                self.last_error.clear();
                self.note("映像出力を復旧しました");
                self.notify("video-recovered");
            }
            Err(e) => {
                self.last_error = if self.recovery.attempts >= 3 {
                    format!("映像出力を復旧できません。動画を開き直してください。 {e}")
                } else {
                    format!("映像出力を再接続中です。 {e}")
                };
            }
        }
        self.update();
    }

    fn replace_display(&mut self) -> Result<(), String> {
        let old = self.movie.as_ref().ok_or("no video")?;
        let path = self.playlist.as_ref().ok_or("no playlist")?.current();
        // Keep the old stamp and paused state until the replacement has
        // presented successfully. Time alone is ambiguous for repeated PTS.
        let stamp = old.current().map(|s| (s.us, s.occurrence(), s.number));
        let info = &self.review.info;
        let host = self.parent.wait(&mut self.video_rect)?;
        let mut output = match host {
            #[cfg(all(test, target_os = "macos"))]
            0 => {
                let (_, w, h) = self.video_rect.ok_or("Missing offscreen size")?;
                Presenter::offscreen(w, h)?
            }
            // SAFETY: same live parent and playback thread as load_current.
            _ => unsafe { Presenter::new(host)? },
        };
        output.set_tone_mapping(self.config.tone_mapping)?;
        output.set_native_hdr(self.config.native_hdr)?;
        output.set_view(
            info.zoom as f32 / 100.,
            info.x as f32 / 100.,
            info.y as f32 / 100.,
        )?;
        let mut cfg = (*self.config).clone();
        // Fall back to CPU decoding on a second failure, for this file only.
        if self.recovery.attempts > 1 {
            cfg.hwdec = false;
            cfg.video_decoders.clear();
        }
        let mut movie = Movie::open(path, &cfg, &mut output)?;
        let mut retained = false;
        if old.companion.is_none()
            && let Some(pin) = info.reference
        {
            retained = movie
                .seek_occurrence(pin.us, pin.occurrence, pin.number, &mut output)
                .is_ok()
                && output.pin_reference().is_ok();
        }
        if let Some((us, k, n)) = stamp {
            movie.seek_occurrence(us, k, n, &mut output)?;
        }
        if let Some(b) = &old.companion {
            retained = movie.compare_file(&b.path, &cfg, &mut output).is_ok()
                && (b.offset == 0 || movie.compare_offset(b.offset, &mut output).is_ok());
        }
        if retained && let Some(pin) = info.reference {
            movie.comparison_visible(pin.visible, &mut output)?;
            output.comparison_mode(
                pin.visible.then_some(pin.split as f32 / 100.),
                pin.difference_gain,
            )?;
        } else {
            movie.companion = None;
            output.clear_reference()?;
        }
        movie.ended = old.ended;
        movie.review_mode = old.review_mode;
        movie.retry_output = old.retry_output;
        if let Some((top, w, h)) = self.video_rect {
            output.resize(0, top, w, h)?;
        }
        self.preview = Preview::default();
        if !retained {
            Arc::make_mut(&mut self.review.info).reference = None;
        }
        movie.audio = self.movie.as_mut().and_then(|old| old.audio.take());
        self.movie = Some(movie);
        self.display = Some(output);
        self.subtitles.invalidate_overlay();
        self.refresh_memory();
        if self.recovery.resume {
            self.movie.as_mut().unwrap().play();
        }
        Ok(())
    }

    fn check_audio(&mut self) {
        if !self.has_com
            || self.config.audio_track == Track::Off
            || self
                .recovery
                .audio_check
                .is_some_and(|next| Instant::now() < next)
        {
            return;
        }
        let (Some(movie), Some(list)) = (&mut self.movie, &self.playlist) else {
            return;
        };
        if movie.audio_tracks.is_empty() {
            return;
        }
        let retry = match &movie.audio {
            Some(audio) => audio.output_changed(),
            None => movie.retry_output,
        };
        if !retry {
            self.recovery.audio_check = Some(Instant::now() + Duration::from_secs(2));
            self.recovery.failures = 0;
            return;
        }
        // A specific endpoint is never rerouted to speakers. Default output
        // follows the default playback device, also after a USB hot-plug.
        match movie.configure_audio(list.current(), &self.config, true, false) {
            Ok(()) if movie.audio.is_some() => {
                self.recovery.failures = 0;
                self.note("音声出力を再接続しました");
                self.notify("audio-recovered");
            }
            _ => {
                self.recovery.failures = (self.recovery.failures + 1).min(4);
            }
        }
        self.recovery.audio_check =
            Some(Instant::now() + Duration::from_millis(500 << self.recovery.failures));
        self.update();
    }
}

#[test]
fn a_second_device_loss_during_cooldown_remembers_playback_and_respects_pause() {
    let mut state = Recovery::default();
    assert!(state.begin_reset(true));
    state.cancel_resume();
    assert!(!state.begin_reset(true));
    assert!(state.resume);
    state.last_reset = Some(Instant::now() - Duration::from_secs(2));
    assert!(state.begin_reset(false));
    assert!(state.resume);
    state.cancel_resume();
    state.last_reset = Some(Instant::now() - Duration::from_secs(2));
    assert!(state.begin_reset(false));
    assert!(!state.resume);
    state.last_reset = Some(Instant::now() - Duration::from_secs(2));
    assert!(!state.begin_reset(false));
}
