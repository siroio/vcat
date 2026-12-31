use super::{AudioDecoder, AudioFrame, check};
use std::{
    collections::BTreeMap,
    ffi::{c_int, c_void},
    path::Path,
    ptr, slice,
};

unsafe extern "C" {
    fn vcat_tempo_open(out: *mut *mut c_void, rate: c_int, speed: f64, mask: u32) -> c_int;
    fn vcat_tempo_free(filter: *mut c_void);
    fn vcat_tempo_push(filter: *mut c_void, samples: *const f32, count: c_int) -> c_int;
    fn vcat_tempo_pull(filter: *mut c_void, samples: *mut *const f32) -> c_int;
}

struct Tempo {
    channels: usize,
    raw: *mut c_void,
    draining: bool,
}

impl Tempo {
    fn new(rate: u32, speed: f64, mask: u32) -> Result<Option<Self>, String> {
        if speed == 1.0 {
            return Ok(None);
        }
        if !(0.25..=4.0).contains(&speed) {
            return Err("Playback speed must be between 0.25 and 4".into());
        }
        let mut filter = Self {
            channels: mask.count_ones() as usize,
            raw: ptr::null_mut(),
            draining: false,
        };
        // AudioDecoder validated the sample rate. Drop also handles partial graphs.
        let ret = unsafe { vcat_tempo_open(&mut filter.raw, rate as c_int, speed, mask) };
        check(ret, "Open tempo filter")?;
        Ok(Some(filter))
    }

    fn push(&mut self, block: Option<Vec<f32>>) -> Result<(), String> {
        let (data, count) = match &block {
            Some(samples) => (samples.as_ptr(), (samples.len() / self.channels) as c_int),
            None => (ptr::null(), 0),
        };
        // The filter takes a copy of each packed block before returning.
        check(
            unsafe { vcat_tempo_push(self.raw, data, count) },
            "Submit audio",
        )?;
        self.draining = block.is_none();
        Ok(())
    }

    fn pull(&mut self) -> Result<Option<Vec<f32>>, String> {
        let mut data = ptr::null();
        let ret = unsafe { vcat_tempo_pull(self.raw, &mut data) };
        let count = check(ret, "Read tempo filter")? as usize;
        // Output is a packed frame borrowed until the next filter call.
        Ok((count > 0)
            .then(|| unsafe { slice::from_raw_parts(data, count * self.channels) }.to_vec()))
    }
}

impl Drop for Tempo {
    fn drop(&mut self) {
        unsafe { vcat_tempo_free(self.raw) }
    }
}

/// Continuous, pitch-preserving stream for a fixed-rate audio device.
pub struct AudioStream {
    decoder: AudioDecoder,
    filter: Option<Tempo>,
    pending: Option<AudioFrame>,
    rate: u32,
    speed: f64,
    origin_us: i64,
    leading_silence: usize,
    next_input: i128,
}

impl AudioStream {
    pub fn open(path: &Path, rate: u32, track: Option<usize>, speed: f64) -> Result<Self, String> {
        Self::open_mask(path, rate, track, speed, 3)
    }

    /// Standard WAVE speaker positions match the low 18 bits of an FFmpeg
    /// native channel layout. Keep the same mask through resampling and tempo.
    pub fn open_mask(
        path: &Path,
        rate: u32,
        track: Option<usize>,
        speed: f64,
        mask: u32,
    ) -> Result<Self, String> {
        Self::open_mask_with_options(path, rate, track, speed, mask, &BTreeMap::new())
    }

    /// Select the named FFmpeg decoder for the chosen track's canonical codec.
    /// Missing entries and `auto` retain FFmpeg's default implementation.
    pub fn open_mask_with_options(
        path: &Path,
        rate: u32,
        track: Option<usize>,
        speed: f64,
        mask: u32,
        rules: &BTreeMap<String, String>,
    ) -> Result<Self, String> {
        let decoder = AudioDecoder::open_mask(path, rate, track, mask, rules)?;
        Ok(Self {
            decoder,
            filter: Tempo::new(rate, speed, mask)?,
            pending: None,
            rate,
            speed,
            origin_us: 0,
            leading_silence: 0,
            next_input: 0,
        })
    }

    pub fn channels(&self) -> usize {
        self.decoder.mask.count_ones() as usize
    }

    pub fn track(&self) -> usize {
        self.decoder.track()
    }

    pub fn codec_name(&self) -> &'static str {
        self.decoder.input.codec_name().unwrap_or("unknown")
    }

    pub fn decoder_name(&self) -> &'static str {
        self.decoder.input.decoder_name()
    }

    /// A negative media position delays the track by inserting silence before zero.
    pub fn seek(&mut self, us: i64) -> Result<(), String> {
        // atempo retains overlapping windows. Rebuilding it prevents sound
        // from the previous position leaking into the new output.
        let filter = Tempo::new(self.rate, self.speed, self.decoder.mask)?;
        let source_us = us.max(0);
        self.decoder.seek(source_us)?;
        self.filter = filter;
        self.pending = None;
        self.origin_us = us;
        // Generate the delay at device rate so the first audio sample does
        // not get mixed with silence inside atempo's overlapping windows.
        self.leading_silence = (us.min(0).unsigned_abs() as f64 * f64::from(self.rate)
            / (1_000_000. * self.speed))
            .ceil() as usize;
        self.next_input = (i128::from(source_us) * i128::from(self.rate) + 999_999) / 1_000_000;
        Ok(())
    }

    /// Convert the number of sample frames heard since the last seek back to
    /// media time. Queued samples must be subtracted by the audio device owner.
    pub fn media_time_us(&self, played: i64) -> i64 {
        let elapsed = played as f64 * self.speed * 1_000_000.0 / f64::from(self.rate);
        self.origin_us.saturating_add(elapsed.round() as i64)
    }

    // Resolve PTS gaps and overlaps on the source timeline before time stretching.
    fn next_input_block(&mut self) -> Result<Option<Vec<f32>>, String> {
        loop {
            if self.pending.is_none() {
                self.pending = self.decoder.next_frame()?;
            }
            let Some(frame) = self.pending.as_ref() else {
                return Ok(None);
            };
            let start = i128::from(frame.pts_us) * i128::from(self.rate) / 1_000_000;
            let offset = self.next_input - start;
            if offset < 0 {
                let silence = (-offset).min(4096);
                self.next_input += silence;
                return Ok(Some(vec![0.; silence as usize * self.channels()]));
            }
            let mut samples = self.pending.take().unwrap().samples;
            let len = (samples.len() / self.channels()) as i128;
            if offset >= len {
                continue;
            }
            if offset > 0 {
                samples.drain(..offset as usize * self.channels());
            }
            self.next_input = start + len;
            return Ok(Some(samples));
        }
    }

    /// Return interleaved f32 blocks until the tempo filter is drained.
    pub fn next_block(&mut self) -> Result<Option<Vec<f32>>, String> {
        if self.leading_silence > 0 {
            let count = self.leading_silence.min(4096);
            self.leading_silence -= count;
            return Ok(Some(vec![0.; count * self.channels()]));
        }
        if self.filter.is_none() {
            return self.next_input_block();
        }
        loop {
            let filter = self.filter.as_mut().unwrap();
            let output = filter.pull()?;
            if output.is_some() || filter.draining {
                return Ok(output);
            }
            let block = self.next_input_block()?;
            self.filter.as_mut().unwrap().push(block)?;
        }
    }
}
