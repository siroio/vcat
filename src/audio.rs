//! Shared-mode WASAPI. The video worker owns all COM objects and services the queue.
use std::path::Path;
use vcat_decode::AudioStream;
use windows::Win32::{Media::Audio::*, System::Com::*};

const RATE: u32 = 48_000;
const CHANNELS: usize = 2;
const SAMPLE_BYTES: u16 = (CHANNELS * size_of::<f32>()) as u16;

pub struct ComApartment;

impl ComApartment {
    pub fn open() -> Option<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .ok()
                .map(|_| Self)
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

pub struct Audio {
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
}

impl Audio {
    pub fn open(path: &Path, track: Option<usize>, speed: f64) -> Result<Self, String> {
        let stream = AudioStream::open(path, RATE, track, speed)?;
        let format = WAVEFORMATEX {
            wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
            nChannels: CHANNELS as u16,
            nSamplesPerSec: RATE,
            nAvgBytesPerSec: RATE * u32::from(SAMPLE_BYTES),
            nBlockAlign: SAMPLE_BYTES,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        // SAFETY: Called only on the COM-initialized worker. The format and device
        // remain alive throughout Initialize. WASAPI does the endpoint conversion.
        let init = || -> windows::core::Result<_> {
            unsafe {
                let devices: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
                let endpoint = devices.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
                let client: IAudioClient = endpoint.Activate(CLSCTX_ALL, None)?;
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                    800_000,
                    0,
                    &format,
                    None,
                )?;
                let capacity = client.GetBufferSize()?;
                let renderer: IAudioRenderClient = client.GetService()?;
                Ok((client, renderer, capacity))
            }
        };
        let (client, renderer, capacity) = init().map_err(|e| e.to_string())?;
        Ok(Self {
            stream,
            client,
            renderer,
            capacity,
            pending: Vec::new(),
            offset: 0,
            written: 0,
            playing: false,
            exhausted: false,
            gain: 1.0,
        })
    }

    pub fn track(&self) -> usize {
        self.stream.track()
    }

    pub fn set_volume(&mut self, volume: u8, muted: bool) {
        self.gain = if muted {
            0.0
        } else {
            f32::from(volume.min(100)) / 100.0
        };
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
    }

    pub fn start(&mut self, us: i64) -> Result<(), String> {
        let fresh = self.written == 0 && !self.exhausted && us == 0;
        self.stop();
        if !fresh {
            self.stream.seek(us)?;
        }
        self.exhausted = false;
        self.written = 0;
        self.pump()?;
        unsafe {
            self.client.Start().map_err(|e| e.to_string())?;
        }
        self.playing = true;
        Ok(())
    }

    /// Return the media time of the next sample to be played. After the audio
    /// track drains, the video scheduler continues with its monotonic clock.
    pub fn pump(&mut self) -> Result<Option<i64>, String> {
        let queued = unsafe { self.client.GetCurrentPadding() }.map_err(|e| e.to_string())?;
        let played = self.written - i64::from(queued);
        let mut room = self.capacity.saturating_sub(queued);
        while room > 0 && !self.exhausted {
            if self.offset == self.pending.len() {
                let Some(block) = self.stream.next_block()? else {
                    self.exhausted = true;
                    break;
                };
                self.pending = block;
                self.offset = 0;
            }
            let available = (self.pending.len() - self.offset) / CHANNELS;
            let count = room.min(available as u32);
            // SAFETY: count <= free WASAPI frames. Every frame contains two
            // f32 values and pending contains at least that many samples.
            unsafe {
                let dst = self.renderer.GetBuffer(count).map_err(|e| e.to_string())?;
                let samples = count as usize * CHANNELS;
                if self.gain == 0.0 {
                    std::ptr::write_bytes(dst, 0, samples * size_of::<f32>());
                } else {
                    let src = self.pending.as_ptr().add(self.offset);
                    let out = dst.cast::<f32>();
                    if self.gain == 1.0 {
                        std::ptr::copy_nonoverlapping(src, out, samples);
                    } else {
                        for i in 0..samples {
                            out.add(i).write(*src.add(i) * self.gain);
                        }
                    }
                }
                self.renderer
                    .ReleaseBuffer(count, 0)
                    .map_err(|e| e.to_string())?;
            }
            room -= count;
            self.offset += count as usize * CHANNELS;
            self.written += i64::from(count);
        }
        Ok((!self.exhausted || self.written > played).then(|| self.stream.media_time_us(played)))
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop();
    }
}
