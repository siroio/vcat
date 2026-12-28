//! Shared-mode WASAPI. The video worker owns all COM objects and services the queue.
use std::path::Path;
use vcat_decode::{AudioDecoder, AudioFrame};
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
    decoder: AudioDecoder,
    client: IAudioClient,
    renderer: IAudioRenderClient,
    capacity: u32,
    pending: Option<AudioFrame>,
    written: i64,
    playing: bool,
    exhausted: bool,
    gain: f32,
}

fn sample_at(us: i64) -> i64 {
    (us * i64::from(RATE)).div_euclid(1_000_000)
}

impl Audio {
    pub fn open(path: &Path) -> Result<Self, String> {
        let decoder = AudioDecoder::open(path, RATE)?;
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
            decoder,
            client,
            renderer,
            capacity,
            pending: None,
            written: 0,
            playing: false,
            exhausted: false,
            gain: 1.0,
        })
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
        self.pending = None;
    }

    pub fn start(&mut self, us: i64) -> Result<(), String> {
        let fresh = self.written == 0 && !self.exhausted && us == 0;
        self.stop();
        if !fresh {
            self.decoder.seek(us)?;
        }
        self.exhausted = false;
        self.written = sample_at(us);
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
            if self.pending.is_none() {
                self.pending = self.decoder.next_frame()?;
            }
            let Some(frame) = self.pending.as_ref() else {
                self.exhausted = true;
                break;
            };
            let offset = self.written - sample_at(frame.pts_us);
            let len = (frame.samples.len() / CHANNELS) as i64;
            if offset >= len {
                self.pending = None;
                continue;
            }
            let available = if offset < 0 { -offset } else { len - offset };
            let count = i64::from(room).min(available) as u32;
            // SAFETY: count <= free WASAPI frames. Every frame contains two
            // f32 values. Gaps are silent; overlaps are trimmed at the cursor.
            unsafe {
                let dst = self.renderer.GetBuffer(count).map_err(|e| e.to_string())?;
                let samples = count as usize * CHANNELS;
                if offset < 0 || self.gain == 0.0 {
                    std::ptr::write_bytes(dst, 0, samples * size_of::<f32>());
                } else {
                    let src = frame.samples.as_ptr().add(offset as usize * CHANNELS);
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
            self.written += i64::from(count);
        }
        Ok(
            (!self.exhausted || self.written > played)
                .then(|| played * 1_000_000 / i64::from(RATE)),
        )
    }
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop();
    }
}
