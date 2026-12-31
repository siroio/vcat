#[cfg(any(target_os = "macos", test))]
use super::timeline::BUFFER_COUNT;
use super::{AudioLayout, Config};
#[cfg(windows)]
use super::{
    CoTaskMemFree, IAudioClient, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
};
#[cfg(windows)]
use windows::core::GUID;

#[cfg(windows)]
const EXTENSIBLE: u16 = 0xfffe;
#[cfg(windows)]
const EXTRA: u16 = (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16;
#[cfg(windows)]
const IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Mix {
    pub rate: u32,
    pub mask: u32,
}

impl Mix {
    pub(super) const STEREO: Self = Self {
        rate: 48_000,
        mask: 3,
    };

    /// Choose one application rate for the decoder, tempo, DSP, meter and
    /// device stream. The shared OS mixer still owns the hardware format.
    pub(super) fn configured(self, config: &Config) -> Self {
        match config.options.sample_rate {
            rate @ 44_100..=192_000 => Self { rate, ..self },
            _ => self,
        }
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn frames_per_buffer(self, ms: u16) -> u32 {
        // AudioQueue buffers must contain a whole number of sample frames.
        (self.rate * u32::from(ms.clamp(20, 250))).div_ceil(1000 * BUFFER_COUNT as u32)
    }

    // FFmpeg, WASAPI and Core Audio bitmaps agree on the low 18 speakers.
    pub(super) fn fixed(layout: AudioLayout) -> Option<Self> {
        Some(match layout {
            AudioLayout::Stereo => Self::STEREO,
            // 5.1 surround with side speakers, 7.1 with both side and rear.
            AudioLayout::Surround51 => Self {
                mask: 0x60f,
                ..Self::STEREO
            },
            AudioLayout::Surround71 => Self {
                mask: 0x63f,
                ..Self::STEREO
            },
            AudioLayout::Native => return None,
        })
    }

    #[cfg(windows)]
    pub(super) fn choose(
        layout: AudioLayout,
        client: &IAudioClient,
    ) -> windows::core::Result<Self> {
        if let Some(mix) = Self::fixed(layout) {
            return Ok(mix);
        }
        // SAFETY: GetMixFormat returns a COM allocation containing at
        // least WAVEFORMATEX plus cbSize bytes; never retain its pointer.
        unsafe {
            let raw = client.GetMixFormat()?;
            let fmt = *raw;
            let mask = if fmt.wFormatTag == EXTENSIBLE && fmt.cbSize >= EXTRA {
                (*raw.cast::<WAVEFORMATEXTENSIBLE>()).dwChannelMask
            } else {
                0
            };
            CoTaskMemFree(Some(raw.cast()));
            Ok(Self::native(fmt.nSamplesPerSec, fmt.nChannels, mask))
        }
    }

    pub(super) fn native(rate: u32, channels: u16, mask: u32) -> Self {
        let mask = match (mask, channels) {
            (0, 1) => 4,
            (0, 2) => 3,
            _ => mask,
        };
        // Never guess speaker positions for an ambiguous multichannel mix.
        if !(8_000..=384_000).contains(&rate)
            || !(1..=8).contains(&channels)
            || mask > 0x3ffff
            || mask.count_ones() != u32::from(channels)
        {
            return Self::STEREO;
        }
        Self { rate, mask }
    }

    #[cfg(windows)]
    pub(super) fn format(self) -> WAVEFORMATEXTENSIBLE {
        let channels = self.mask.count_ones() as u16;
        let align = channels * size_of::<f32>() as u16;
        let stereo = self.mask == 3;
        WAVEFORMATEXTENSIBLE {
            Format: WAVEFORMATEX {
                wFormatTag: if stereo { 3 } else { EXTENSIBLE },
                nChannels: channels,
                nSamplesPerSec: self.rate,
                nAvgBytesPerSec: self.rate * u32::from(align),
                nBlockAlign: align,
                wBitsPerSample: 32,
                cbSize: if stereo { 0 } else { EXTRA },
            },
            Samples: WAVEFORMATEXTENSIBLE_0 {
                wValidBitsPerSample: 32,
            },
            dwChannelMask: self.mask,
            SubFormat: IEEE_FLOAT,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_rate_keeps_speaker_positions_and_queue_duration() {
        let mut config = Config::default();
        let native = Mix::native(96_000, 6, 0x60f);
        assert_eq!(native.configured(&config), native);
        assert_eq!(Mix::STEREO.configured(&config), Mix::STEREO);
        assert_eq!(Mix::STEREO.frames_per_buffer(config.options.buffer_ms), 960);
        for rate in [44_100, 48_000, 88_200, 96_000, 176_400, 192_000] {
            config.options.sample_rate = rate;
            let mix = native.configured(&config);
            assert_eq!(mix, Mix { rate, mask: 0x60f });
            for ms in [20, 37, 80, 250] {
                let total = mix.frames_per_buffer(ms) * BUFFER_COUNT as u32;
                assert!((total * 1000 - rate * u32::from(ms)) < 1000 * BUFFER_COUNT as u32);
            }
            #[cfg(windows)]
            assert_eq!({ mix.format().Format.nSamplesPerSec }, rate);
        }
    }

    #[test]
    fn fixed_layouts_keep_ffmpeg_speaker_positions_at_48khz() {
        for (layout, mask) in [
            (AudioLayout::Stereo, 3),
            (AudioLayout::Surround51, 0x60f),
            (AudioLayout::Surround71, 0x63f),
        ] {
            assert_eq!(Mix::fixed(layout), Some(Mix { rate: 48_000, mask }));
        }
        assert_eq!(Mix::fixed(AudioLayout::Native), None);
    }

    #[test]
    fn native_mix_validates_masks_and_keeps_speaker_order() {
        for (rate, channels, mask) in [(48_000, 6, 0x60f), (96_000, 8, 0x63f), (44_100, 6, 0x3f)] {
            let mix = Mix::native(rate, channels, mask);
            assert_eq!(mix, Mix { rate, mask });
            #[cfg(windows)]
            {
                let fmt = mix.format();
                assert_eq!({ fmt.Format.nBlockAlign }, channels * 4);
                assert_eq!({ fmt.Format.cbSize }, 22);
                assert_eq!(
                    { fmt.Format.nAvgBytesPerSec },
                    rate * u32::from(channels) * 4
                );
                assert_eq!({ fmt.dwChannelMask }, mask);
            }
        }
        assert_eq!(Mix::native(44_100, 1, 0).mask, 4);
        assert_eq!(Mix::native(48_000, 2, 0), Mix::STEREO);
        for (rate, channels, mask) in [
            (0, 2, 3),
            (48_000, 9, 511),
            (96_000, 6, 0),
            (48_000, 8, 0x60f),
        ] {
            assert_eq!(Mix::native(rate, channels, mask), Mix::STEREO);
        }
    }
}
