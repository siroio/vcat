//! The video worker owns the audio output and services its bounded queue.
use std::path::Path;
use vcat_controls::{AudioLayout, Config, Options};
use vcat_decode::AudioStream;
#[cfg(windows)]
use windows::Win32::{Media::Audio::*, System::Com::*};

mod effects;
#[cfg(windows)]
mod endpoint;
#[cfg(target_os = "macos")]
mod macos;
mod mix;
#[cfg(any(target_os = "macos", test))]
mod timeline;
use effects::Effects;
#[cfg(target_os = "macos")]
pub use macos::{Audio, output_devices};
use mix::Mix;

#[derive(Debug)]
pub enum AudioError {
    Media(String),
    Device(String),
}
impl std::fmt::Display for AudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Media(s) | Self::Device(s) => f.write_str(s),
        }
    }
}

#[cfg(windows)]
fn output_error(e: windows::core::Error) -> AudioError {
    AudioError::Device(endpoint::output_error(e))
}

// The compact display has two meters even for multichannel output.
const CHANNELS: usize = 2;

// Keep pending levels separate from the visible meter. The device can accept
// an entire buffer before any of those samples have actually played.
const METER_BINS: usize = 32;

struct PeakMeter {
    mix: Mix,
    queued: [[f32; CHANNELS]; METER_BINS],
    levels: [f32; CHANNELS],
    hold_until: [i64; CHANNELS],
    next_bin: i64,
    bin_frames: i64,
    decay: f32,
}

impl PeakMeter {
    fn new(capacity: u32, mix: Mix) -> Self {
        // Target 5 ms bins. Leave space for a partial bin at the read cursor
        // even on devices that allocate more than the requested buffer size.
        let frames = (mix.rate / 200).max(capacity.div_ceil(METER_BINS as u32 - 1));
        Self {
            mix,
            queued: [[0.; CHANNELS]; METER_BINS],
            levels: [0.; CHANNELS],
            hold_until: [0; CHANNELS],
            next_bin: 0,
            bin_frames: i64::from(frames),
            // 48 dB/s at the device sample rate, independent of playback speed.
            decay: 10_f32.powf(-48. / 20. * frames as f32 / mix.rate as f32),
        }
    }

    fn clear(&mut self, written: i64) {
        self.queued.fill([0.; CHANNELS]);
        self.levels = [0.; CHANNELS];
        self.hold_until = [0; CHANNELS];
        self.next_bin = written / self.bin_frames;
    }

    fn record(&mut self, mut written: i64, samples: &[f32], gain: f32) {
        let mut frames = samples;
        let channels = self.mix.mask.count_ones() as usize;
        debug_assert!(samples.len().is_multiple_of(channels));
        while !frames.is_empty() {
            let bin = written / self.bin_frames;
            let room = self.bin_frames - written % self.bin_frames;
            let (block, rest) = frames.split_at(frames.len().min(room as usize * channels));
            let mut left = 0_f32;
            let mut right = 0_f32;
            if self.mix.mask == 3 {
                for [l, r] in block.as_chunks::<2>().0 {
                    left = left.max(l.abs());
                    right = right.max(r.abs());
                }
            } else {
                // Display each side's highest peak, including center and LFE
                // on both sides. The interleaved playback data stays untouched.
                let mut mask = self.mix.mask;
                for ch in 0..channels {
                    let peak = block[ch..]
                        .iter()
                        .step_by(channels)
                        .fold(0_f32, |p, v| p.max(v.abs()));
                    match mask.trailing_zeros() {
                        0 | 4 | 6 | 9 | 12 | 15 => left = left.max(peak),
                        1 | 5 | 7 | 10 | 14 | 17 => right = right.max(peak),
                        _ => {
                            left = left.max(peak);
                            right = right.max(peak);
                        }
                    }
                    mask &= mask - 1;
                }
            }
            // Gain is constant during a write, so apply it once per channel.
            let peak = &mut self.queued[bin as usize % METER_BINS];
            peak[0] = peak[0].max(left * gain).min(1.);
            peak[1] = peak[1].max(right * gain).min(1.);
            written += (block.len() / channels) as i64;
            frames = rest;
        }
    }

    fn advance(&mut self, played: i64) {
        while self.next_bin < played / self.bin_frames {
            let peak = std::mem::take(&mut self.queued[self.next_bin as usize % METER_BINS]);
            self.next_bin += 1;
            let end = self.next_bin * self.bin_frames;
            for (ch, sample) in peak.into_iter().enumerate() {
                let level = &mut self.levels[ch];
                if sample >= *level {
                    *level = sample;
                    self.hold_until[ch] = end + i64::from(self.mix.rate / 25); // 40 ms
                } else if end > self.hold_until[ch] {
                    *level = sample.max(*level * self.decay);
                    if *level < 0.001 {
                        *level = 0.;
                    }
                }
            }
        }
    }
}

pub struct ComApartment;

impl ComApartment {
    // Core Audio needs no per-thread initialization. Individual endpoints
    // are checked lazily when a clip contains an enabled audio track.
    #[cfg(target_os = "macos")]
    pub fn open() -> Option<Self> {
        Some(Self)
    }

    #[cfg(windows)]
    pub fn open() -> Option<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .ok()
                .map(|_| Self)
        }
    }
}

#[cfg(windows)]
impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

/// Active render endpoint IDs and localized names. No audio clients are
/// activated. Calling this on demand also works outside the playback thread.
#[cfg(windows)]
pub fn output_devices() -> Result<Vec<(String, String)>, String> {
    // Balance a successful COM initialization, including nested MTA calls.
    // A UI thread already in an STA keeps its existing apartment.
    let _apartment = ComApartment::open();
    endpoint::list().map_err(endpoint::output_error)
}

#[cfg(windows)]
pub struct Audio {
    default_id: Option<String>,
    stream: AudioStream,
    client: IAudioClient,
    renderer: IAudioRenderClient,
    capacity: u32,
    pending: Vec<f32>,
    offset: usize,
    written: i64,
    playing: bool,
    exhausted: bool,
    gain: f32,
    effects: Effects,
    meter: PeakMeter,
}

impl Audio {
    pub fn output_format(&self) -> (usize, u32) {
        (self.stream.channels(), self.meter.mix.rate)
    }

    pub fn track(&self) -> usize {
        self.stream.track()
    }

    pub fn codec_name(&self) -> &'static str {
        self.stream.codec_name()
    }

    pub fn decoder_name(&self) -> &'static str {
        self.stream.decoder_name()
    }

    /// Linear post-gain left and right peaks, synchronized to played audio.
    pub fn peaks(&self) -> [f32; 2] {
        self.meter.levels
    }

    /// Changes apply to the next write. Keep PCM already in the device queue
    /// and its meter bins synchronized with the current playback clock.
    pub fn set_effects(&mut self, options: &Options) {
        self.effects.configure(options);
    }
}

fn volume_gain(volume: u8, muted: bool) -> f32 {
    if muted {
        0.
    } else {
        f32::from(volume.min(100)) / 100.
    }
}

fn open_stream(
    path: &Path,
    track: Option<usize>,
    speed: f64,
    mix: Mix,
    config: &Config,
) -> Result<AudioStream, AudioError> {
    AudioStream::open_mask_with_options(
        path,
        mix.rate,
        track,
        speed,
        mix.mask,
        &config.audio_decoders,
    )
    .map_err(AudioError::Media)
}

#[cfg(windows)]
impl Audio {
    /// Use the multimedia default for None. Never silently reroute a selected
    /// endpoint to another device or change Windows audio settings.
    pub fn open_configured(
        path: &Path,
        track: Option<usize>,
        speed: f64,
        config: &Config,
    ) -> Result<Self, AudioError> {
        let endpoint = config.audio_device.as_deref();
        // SAFETY: Called only on the COM-initialized worker. The format and device
        // remain alive throughout Initialize. WASAPI does the endpoint conversion.
        let init = || -> windows::core::Result<_> {
            unsafe {
                let device = endpoint::select(endpoint)?;
                let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
                let mix = Mix::choose(config.audio_layout, &client)?.configured(config);
                let format = mix.format();
                // WASAPI takes a requested duration in 100 ns units. Use the
                // actual capacity it grants below for queue and meter timing.
                let duration = i64::from(config.options.buffer_ms.clamp(20, 250)) * 10_000;
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    duration,
                    0,
                    std::ptr::from_ref(&format).cast(),
                    None,
                )?;
                let capacity = client.GetBufferSize()?;
                let renderer: IAudioRenderClient = client.GetService()?;
                let default_id = if endpoint.is_none() {
                    endpoint::device_id(&device)
                } else {
                    None
                };
                Ok((client, renderer, capacity, default_id, mix))
            }
        };
        let (client, renderer, capacity, default_id, mix) = init().map_err(output_error)?;
        let stream = open_stream(path, track, speed, mix, config)?;
        Ok(Self {
            default_id,
            stream,
            client,
            renderer,
            capacity,
            pending: Vec::new(),
            offset: 0,
            written: 0,
            playing: false,
            exhausted: false,
            gain: volume_gain(config.volume, config.muted),
            effects: Effects::new(mix, &config.options),
            meter: PeakMeter::new(capacity, mix),
        })
    }

    pub fn output_changed(&self) -> bool {
        if unsafe { self.client.GetCurrentPadding() }.is_err() {
            return true;
        }
        self.default_id.as_ref().is_some_and(|old| {
            endpoint::select(None)
                .ok()
                .and_then(|d| endpoint::device_id(&d))
                .is_some_and(|current| current != *old)
        })
    }

    pub fn set_volume(&mut self, volume: u8, muted: bool) {
        self.gain = volume_gain(volume, muted);
        if self.gain == 0. {
            self.effects.reset();
            self.meter.clear(self.written);
        }
    }

    pub fn stop(&mut self) {
        if self.playing {
            unsafe {
                let _ = self.client.Stop();
                let _ = self.client.Reset();
            }
            self.playing = false;
        }
        self.pending.clear();
        self.offset = 0;
        self.effects.reset();
        self.meter.clear(0);
    }

    pub fn start(&mut self, us: i64) -> Result<(), AudioError> {
        let fresh = self.written == 0 && !self.exhausted && us == 0;
        self.stop();
        if !fresh {
            self.stream.seek(us).map_err(AudioError::Media)?;
        }
        self.exhausted = false;
        self.written = 0;
        self.pump()?;
        unsafe {
            self.client.Start().map_err(output_error)?;
        }
        self.playing = true;
        Ok(())
    }

    /// Return the media time of the next sample to be played. After the audio
    /// track drains, the video scheduler continues with its monotonic clock.
    pub fn pump(&mut self) -> Result<Option<i64>, AudioError> {
        let queued = unsafe { self.client.GetCurrentPadding() }.map_err(output_error)?;
        let played = self.written - i64::from(queued);
        self.meter.advance(played);
        let mut room = self.capacity.saturating_sub(queued);
        let channels = self.stream.channels();
        while room > 0 && !self.exhausted {
            if self.offset == self.pending.len() {
                let Some(block) = self.stream.next_block().map_err(AudioError::Media)? else {
                    self.exhausted = true;
                    break;
                };
                self.pending = block;
                self.offset = 0;
            }
            let available = (self.pending.len() - self.offset) / channels;
            let count = room.min(available as u32);
            let end = self.offset + count as usize * channels;
            let block = &mut self.pending[self.offset..end];
            let gain = self.effects.prepare(block, self.gain);
            // SAFETY: count <= free WASAPI frames. The stream and WASAPI
            // use the same channel mask and packed f32 representation.
            unsafe {
                let dst = self.renderer.GetBuffer(count).map_err(output_error)?;
                if gain == 0.0 {
                    std::ptr::write_bytes(dst, 0, size_of_val(block));
                } else {
                    let out = dst.cast::<f32>();
                    if gain == 1.0 {
                        std::ptr::copy_nonoverlapping(block.as_ptr(), out, block.len());
                    } else {
                        for (i, sample) in block.iter().enumerate() {
                            out.add(i).write(*sample * gain);
                        }
                    }
                }
                self.renderer
                    .ReleaseBuffer(count, 0)
                    .map_err(output_error)?;
            }
            if gain > 0. {
                self.meter.record(self.written, block, gain);
            }
            room -= count;
            self.offset = end;
            self.written += i64::from(count);
        }
        if self.exhausted && self.written == played {
            self.meter.clear(self.written);
            return Ok(None);
        }
        Ok(Some(self.stream.media_time_us(played)))
    }
}

#[cfg(windows)]
impl Drop for Audio {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_queue_shows_routed_peaks_only_when_they_play() {
        let mix = Mix {
            rate: 192_000,
            mask: 3,
        };
        let capacity = mix.rate / 4;
        let mut meter = PeakMeter::new(capacity, mix);
        let mut effects = Effects::new(
            mix,
            &Options {
                stereo: vcat_controls::StereoMode::Swap,
                balance: 50,
                ..Options::default()
            },
        );
        let mut samples = [0.25, 1.];
        let gain = effects.prepare(&mut samples, volume_gain(50, false));
        meter.record(i64::from(capacity) - 1, &samples, gain);
        meter.advance(meter.bin_frames);
        assert_eq!(meter.levels, [0., 0.]);
        meter.advance(i64::from(capacity) + meter.bin_frames);
        assert_eq!(meter.levels, [0.25, 0.125]);
    }

    #[test]
    fn meter_waits_for_playback_and_combines_partial_writes_after_gain() {
        let mut meter = PeakMeter::new(3840, Mix::STEREO);
        let bin = meter.bin_frames;
        meter.record(0, &[-0.8, 0.3, 0.1, -0.2], 0.5);
        meter.record(bin - 1, &[0.1, -0.7, 1.5, 0.2], 1.);
        meter.advance(bin - 1);
        assert_eq!(meter.levels, [0., 0.]);
        meter.advance(bin);
        assert_eq!(meter.levels, [0.4, 0.7]);
        meter.advance(2 * bin);
        assert_eq!(meter.levels, [1., 0.7]);
    }

    #[test]
    fn meter_holds_then_decays_at_device_rate_and_forgets_consumed_bins() {
        let mut meter = PeakMeter::new(3840, Mix::STEREO);
        let bin = meter.bin_frames;
        meter.record(0, &[1., 0.], 1.);
        meter.advance(bin + 1920);
        assert_eq!(meter.levels, [1., 0.]);
        meter.advance(bin + 1920 + 12_000);
        // 250 ms after the hold, a full-scale impulse has fallen by 12 dB.
        assert!((meter.levels[0] - 0.2512).abs() < 0.001);
        meter.advance(2 * i64::from(Mix::STEREO.rate));
        assert_eq!(meter.levels, [0., 0.]);
    }

    #[test]
    fn mute_and_seek_clear_queued_audio_and_hold_state() {
        let mut meter = PeakMeter::new(3840, Mix::STEREO);
        let bin = meter.bin_frames;
        meter.record(0, &[1., 0.8], 1.);
        meter.record(bin, &[0.8, 1.], 1.);
        meter.advance(bin);
        meter.clear(2 * bin);
        assert_eq!(meter.levels, [0., 0.]);
        meter.advance(2 * bin);
        assert_eq!(meter.levels, [0., 0.]);
        meter.record(2 * bin, &[0.1, 0.2], 1.);
        meter.advance(3 * bin);
        assert_eq!(meter.levels, [0.1, 0.2]);
        meter.clear(0);
        meter.record(0, &[0., 0.1], 1.);
        meter.advance(bin);
        assert_eq!(meter.levels, [0., 0.1]);
    }
}
