//! Reconfigure the active stream only when a preference affects it.
use super::{Config, Player};
use std::sync::Arc;
use vcat_controls::Preference;

impl Player {
    pub(super) fn select_decoder(
        &mut self,
        audio: bool,
        codec: &str,
        decoder: &str,
    ) -> Result<(), String> {
        // Allow clearing a rule even if a different build supplied it.
        let rules = if audio {
            &self.config.audio_decoders
        } else {
            &self.config.video_decoders
        };
        if decoder != "auto" || !rules.contains_key(codec) {
            crate::decoders::validate(audio, codec, decoder)?;
        }
        if self.config.decoder(audio, codec) == decoder {
            return Ok(());
        }
        let mut next = (*self.config).clone();
        next.set_decoder(audio, codec, decoder)?;
        if !audio {
            self.switch_video(&next)?;
        } else if self.audio_decoder_changed(&next) {
            return self.switch_output(next, true);
        }
        self.config = Arc::new(next);
        Ok(())
    }

    pub(super) fn audio_decoder_changed(&self, next: &Config) -> bool {
        self.movie.as_ref().is_some_and(|m| {
            if let Some(out) = &m.audio {
                let codec = out.codec_name();
                self.config.decoder(true, codec) != next.decoder(true, codec)
            } else {
                !m.audio_tracks.is_empty() && self.config.audio_decoders != next.audio_decoders
            }
        })
    }

    pub(super) fn switch_video(&mut self, next: &Config) -> Result<(), String> {
        let Some(movie) = &self.movie else {
            return Ok(());
        };
        let codec = movie.decoder.codec_name();
        let rule = next.decoder(false, codec);
        let change = rule != self.config.decoder(false, codec)
            || rule == "auto" && next.hwdec != self.config.hwdec
            || !movie.decoder.hardware() && next.options.threads != self.config.options.threads;
        if !change {
            return Ok(());
        }

        self.stop_rewind();
        self.cancel_jump();
        let path = self.playlist.as_ref().ok_or("no playlist")?.current();
        let display = self.display.as_mut().ok_or("no display")?;
        self.preview.clear(display);
        let movie = self.movie.as_mut().unwrap();
        let playing = movie.playing();
        movie.pause();
        let switched = movie.switch_decoder(path, next, display);
        if playing {
            movie.play();
        }
        switched?;
        self.subtitles.invalidate_overlay();
        self.refresh_memory();
        Ok(())
    }

    pub(super) fn set_preference(&mut self, pref: Preference) -> Result<(), String> {
        use Preference::*;
        match pref {
            VideoThreads(_) | SampleRate(_) | BufferMs(_) => {
                let mut next = (*self.config).clone();
                next.options.apply(pref);
                if next.options == self.config.options {
                    return Ok(());
                }
                if matches!(pref, VideoThreads(_)) {
                    self.switch_video(&next)?;
                    self.config = Arc::new(next);
                } else {
                    self.switch_output(next, true)?;
                }
            }
            _ => {
                let options = &mut Arc::make_mut(&mut self.config).options;
                options.apply(pref);
                if matches!(
                    pref,
                    Balance(_) | Stereo(_) | Preamp(_) | Bass(_) | Mid(_) | Treble(_)
                ) && let Some(output) = self.movie.as_mut().and_then(|m| m.audio.as_mut())
                {
                    output.set_effects(options);
                }
            }
        }
        Ok(())
    }
}
