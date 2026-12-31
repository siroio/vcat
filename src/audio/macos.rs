//! Apple Silicon playback. FFmpeg provides packed f32 samples at the selected
//! rate and speaker positions. The system mixer owns the physical device.
use super::{
    AudioError, AudioLayout, AudioStream, Mix, Path, PeakMeter,
    timeline::{BUFFER_COUNT, Timeline},
};
use std::time::{Duration, Instant};

mod device;
mod queue;
use device::Device;
pub use device::output_devices;
use queue::Queue;

fn check(status: i32) -> Result<(), AudioError> {
    if status == 0 {
        return Ok(());
    }
    Err(AudioError::Device(format!(
        "Core Audio 出力エラー ({status})"
    )))
}

pub struct Audio {
    queue: Queue,
    device: Device,
    stream: AudioStream,
    pending: Vec<f32>,
    offset: usize,
    timeline: Timeline,
    last_progress: Instant,
    fresh: bool,
    playing: bool,
    exhausted: bool,
    failed: bool,
    native_layout: bool,
    gain: f32,
    meter: PeakMeter,
}

impl Audio {
    pub fn open_on(
        path: &Path,
        track: Option<usize>,
        speed: f64,
        endpoint: Option<&str>,
        layout: AudioLayout,
    ) -> Result<Self, AudioError> {
        let device = Device::select(endpoint)?;
        let mix = Mix::fixed(layout).unwrap_or_else(|| device.native_mix());
        let frames = mix.rate / 50; // Four 20 ms buffers, as much lead as WASAPI.
        let queue = Queue::open(&device, mix, frames)?;
        let stream = AudioStream::open_mask(path, mix.rate, track, speed, mix.mask)
            .map_err(AudioError::Media)?;
        Ok(Self {
            queue,
            device,
            stream,
            pending: Vec::new(),
            offset: 0,
            timeline: Timeline::default(),
            last_progress: Instant::now(),
            fresh: true,
            playing: false,
            exhausted: false,
            failed: false,
            native_layout: layout == AudioLayout::Native,
            gain: 1.0,
            meter: PeakMeter::new(frames * BUFFER_COUNT as u32, mix),
        })
    }

    pub fn output_format(&self) -> (usize, u32) {
        (self.stream.channels(), self.meter.mix.rate)
    }

    pub fn track(&self) -> usize {
        self.stream.track()
    }

    pub fn output_changed(&self) -> bool {
        self.failed
            || self.device.changed()
            || (self.native_layout && self.device.native_mix() != self.meter.mix)
    }

    pub fn peaks(&self) -> [f32; 2] {
        self.meter.levels
    }

    pub fn set_volume(&mut self, volume: u8, muted: bool) {
        self.gain = if muted {
            0.0
        } else {
            f32::from(volume.min(100)) / 100.0
        };
        if self.gain == 0. {
            self.meter.clear(self.timeline.written);
        }
    }

    pub fn stop(&mut self) {
        if self.playing {
            // A failed reset leaves buffer ownership uncertain. Let the
            // player's device recovery replace the queue before reusing it.
            self.failed = self.queue.stop().is_err();
            self.playing = false;
        }
        self.pending.clear();
        self.offset = 0;
        self.timeline.clear();
        self.meter.clear(0);
    }

    pub fn start(&mut self, us: i64) -> Result<(), AudioError> {
        self.stop();
        if self.failed {
            return Err(AudioError::Device("Core Audio 出力を再開できません".into()));
        }
        if !self.fresh || us != 0 {
            self.stream.seek(us).map_err(AudioError::Media)?;
        }
        self.fresh = false;
        self.exhausted = false;
        self.fill()?;
        if !self.timeline.is_empty() {
            self.queue.start()?;
            self.playing = true;
            self.last_progress = Instant::now();
        }
        Ok(())
    }

    fn fill(&mut self) -> Result<(), AudioError> {
        let channels = self.stream.channels();
        while !self.exhausted && !self.timeline.full() {
            let Some(buf) = self.queue.next_buffer() else {
                break;
            };
            let mut used = 0;
            while used < buf.len() {
                if self.offset == self.pending.len() {
                    let Some(block) = self.stream.next_block().map_err(AudioError::Media)? else {
                        self.exhausted = true;
                        break;
                    };
                    self.pending = block;
                    self.offset = 0;
                }
                let count = (self.pending.len() - self.offset).min(buf.len() - used);
                let raw = &self.pending[self.offset..self.offset + count];
                let dst = &mut buf[used..used + count];
                write_samples(dst, raw, self.gain);
                used += count;
                self.offset += count;
            }
            if used == 0 {
                break;
            }
            self.meter.record(self.timeline.written, &buf[..used], 1.);
            let start = self.queue.submit(used)?;
            self.timeline.enqueue(start, (used / channels) as i64);
        }
        Ok(())
    }

    pub fn pump(&mut self) -> Result<Option<i64>, AudioError> {
        if !self.playing {
            return Ok(None);
        }
        let previous = self.timeline.played;
        if let Some(sample_time) = self.queue.time()? {
            self.timeline.advance(sample_time);
        }
        let played = self.timeline.played;
        if played > previous {
            self.last_progress = Instant::now();
            self.meter.advance(played);
        } else if self.last_progress.elapsed() > Duration::from_secs(2) {
            // A disconnected or suspended output must not stall video indefinitely.
            return Err(AudioError::Device(
                "Core Audio の再生時計が停止しました".into(),
            ));
        }
        self.fill()?;
        if self.exhausted && self.timeline.is_empty() {
            self.stop();
            return Ok(None);
        }
        Ok(Some(self.stream.media_time_us(played)))
    }
}

fn write_samples(output: &mut [f32], input: &[f32], gain: f32) {
    if gain == 0. {
        output.fill(0.);
    } else if gain == 1. {
        output.copy_from_slice(input);
    } else {
        for (sample, original) in output.iter_mut().zip(input) {
            *sample = *original * gain;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs, io::Write, thread};

    #[test]
    fn volume_and_mute_preserve_interleaved_channel_order_in_reused_buffers() {
        let channels = [0.5, -0.25, 0.75, -0.5, 0.0, 0.25, 1.0, -1.0];
        let mut buffer = [f32::NAN; 8];
        write_samples(&mut buffer, &channels, 0.5);
        assert_eq!(buffer, channels.map(|v| v * 0.5));
        write_samples(&mut buffer, &channels, 0.);
        assert_eq!(buffer, [0.; 8]);
        write_samples(&mut buffer, &channels, 1.);
        assert_eq!(buffer, channels);
    }

    #[test]
    fn a_silent_output_can_pause_seek_and_drain() {
        // Headless runners need no sound card. If an output is present,
        // exercise the complete path without changing device settings.
        if output_devices().unwrap().is_empty() {
            eprintln!("Skipping silent Core Audio playback because no output devices are present");
            return;
        }
        if let Err(error) = Device::select(None) {
            eprintln!(
                "Skipping silent Core Audio playback because the default output is unavailable ({error})"
            );
            return;
        }
        let path = env::temp_dir().join(format!("vcat-silent-{}.wav", std::process::id()));
        let mut file = fs::File::create_new(&path).unwrap();
        // 250 ms of 48 kHz mono PCM16.
        file.write_all(b"RIFF").unwrap();
        file.write_all(&24036_u32.to_le_bytes()).unwrap();
        file.write_all(b"WAVEfmt ").unwrap();
        for n in [16_u32, 0x0001_0001, 48_000, 96_000, 0x0010_0002] {
            file.write_all(&n.to_le_bytes()).unwrap();
        }
        file.write_all(b"data").unwrap();
        file.write_all(&24000_u32.to_le_bytes()).unwrap();
        file.write_all(&[0; 24000]).unwrap();
        drop(file);
        let mut audio = Audio::open_on(&path, Some(1), 1., None, AudioLayout::Stereo).unwrap();
        audio.set_volume(50, true);
        assert_eq!(audio.output_format(), (2, 48_000));
        assert_eq!(audio.track(), 1);
        audio.start(0).unwrap();
        audio.stop();
        assert_eq!(audio.pump().unwrap(), None);
        audio.start(-40_000).unwrap();
        let start = Instant::now();
        let mut last = -40_000;
        while let Some(us) = audio.pump().unwrap() {
            assert!(us >= last && us <= 250_100);
            last = us;
            assert!(start.elapsed() < Duration::from_secs(4));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(last >= 100_000);
        assert_eq!(audio.peaks(), [0., 0.]);
        drop(audio);
        fs::remove_file(path).unwrap();
    }
}
