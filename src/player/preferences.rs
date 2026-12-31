//! Apply a profile to the current movie without reopening or seeking it.
use super::{Command, Config, Player};
use std::sync::Arc;

impl Player {
    pub(super) fn save_profile(&mut self, name: &str) -> Result<(), String> {
        let saved = self.config.save_profile(name, &self.baseline)?;
        // Other players can edit this profile concurrently. Saving must not
        // switch this player's live audio, output device or history budget.
        let current = Arc::make_mut(&mut self.config);
        current.profile = saved.profile;
        current.profiles = saved.profiles;
        self.baseline = self.config.clone();
        self.saved = true;
        Ok(())
    }

    pub(super) fn select_profile(&mut self, name: &str) -> Result<(), String> {
        let next = self.config.load_profile(name)?;
        let previous = self.config.clone();
        if let Err(err) = self
            .apply_profile(next)
            .and_then(|()| self.config.remember_profile())
        {
            if let Err(rollback) = self.apply_profile((*previous).clone()) {
                return Err(format!("{err}（元の設定に戻せませんでした: {rollback}）"));
            }
            return Err(err);
        }
        self.review.map.set_persistent(self.config.resume);
        // Switching profiles keeps the live Lua VMs. Their global edits still
        // need an explicit save, even after applying another profile.
        let mut baseline = self.config.clone();
        if baseline.plugins != self.baseline.plugins
            || baseline.plugin_options != self.baseline.plugin_options
        {
            let target = Arc::make_mut(&mut baseline);
            target.plugins.clone_from(&self.baseline.plugins);
            target
                .plugin_options
                .clone_from(&self.baseline.plugin_options);
        }
        self.baseline = baseline;
        self.saved = self.config == self.baseline;
        Ok(())
    }

    fn apply_profile(&mut self, next: Config) -> Result<(), String> {
        if self.config.subtitle_track != next.subtitle_track {
            self.execute(Command::Subtitle(next.subtitle_track))?;
        }
        if self.config.tone_mapping != next.tone_mapping {
            self.execute(Command::ToneMapping(next.tone_mapping))?;
        }
        if self.config.native_hdr != next.native_hdr {
            self.execute(Command::NativeHdr(next.native_hdr))?;
        }
        let output_changed = self.config.audio_device != next.audio_device
            || self.config.audio_layout != next.audio_layout;
        let cache_changed = self.config.frame_limit_mib != next.frame_limit_mib;
        let limit = next.frame_limit_mib;
        // Replace the audio stream at most once, including when the speed
        // and delay change together. A volume-only edit keeps the clock.
        if output_changed
            || self.config.audio_track != next.audio_track
            || self.config.audio_delay != next.audio_delay
            || self.config.speed != next.speed
        {
            self.switch_output(next, output_changed)?;
        } else {
            if self.config.volume != next.volume || self.config.muted != next.muted {
                self.volume(next.volume, next.muted);
            }
            self.config = Arc::new(next);
        }
        if cache_changed {
            self.execute(Command::CacheLimit(limit))?;
        }
        Ok(())
    }
}
