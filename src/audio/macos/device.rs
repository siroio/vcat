//! Resolve the system output or a persistent Core Audio UID without opening a stream.
use super::{AudioError, Mix, check};
use std::{ffi::c_void, ptr};

const SYSTEM: u32 = 1; // kAudioObjectSystemObject
const BITMAP: u32 = 1 << 16; // kAudioChannelLayoutTag_UseChannelBitmap
const MPEG_5_1_A: u32 = (121 << 16) | 6; // L R C LFE Ls Rs
const WAVE_5_1_B: u32 = (187 << 16) | 6; // L R C LFE Rls Rrs
const MPEG_7_1_C: u32 = (128 << 16) | 8; // L R C LFE Ls Rs Rls Rrs
const WAVE_7_1: u32 = (189 << 16) | 8; // L R C LFE Rls Rrs Ls Rs
const UID: Address = Address::global(b"uid ");
const NAME: Address = Address::global(b"lnam");
const DEVICES: Address = Address::global(b"dev#");
const DEFAULT: Address = Address::global(b"dOut");
const ALIVE: Address = Address::global(b"livn");
const RATE: Address = Address::global(b"nsrt");
const STREAMS: Address = Address::output(b"stm#");
const CHANNELS: Address = Address::output(b"slay");
const LAYOUT: Address = Address::output(b"srnd");

#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

#[repr(C)]
struct Range {
    location: isize,
    length: isize,
}

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(
        object: u32,
        address: &Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        bytes: &mut u32,
    ) -> i32;
    fn AudioObjectGetPropertyData(
        object: u32,
        address: &Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        bytes: &mut u32,
        data: *mut c_void,
    ) -> i32;
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioFormatGetProperty(
        selector: u32,
        spec_size: u32,
        spec: &u32,
        size: &mut u32,
        data: *mut c_void,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringGetLength(value: *const c_void) -> isize;
    fn CFStringGetCharacters(value: *const c_void, range: Range, chars: *mut u16);
    fn CFRelease(obj: *const c_void);
    fn CFEqual(a: *const c_void, b: *const c_void) -> u8;
}

impl Address {
    const fn global(key: &[u8; 4]) -> Self {
        Self {
            selector: u32::from_be_bytes(*key),
            scope: u32::from_be_bytes(*b"glob"),
            element: 0,
        }
    }

    const fn output(key: &[u8; 4]) -> Self {
        Self {
            scope: u32::from_be_bytes(*b"outp"),
            ..Self::global(key)
        }
    }

    fn size(&self, id: u32) -> Result<u32, AudioError> {
        let mut bytes = 0;
        // SAFETY: None of these properties takes a qualifier.
        check(unsafe { AudioObjectGetPropertyDataSize(id, self, 0, ptr::null(), &mut bytes) })?;
        Ok(bytes)
    }

    // SAFETY: caller supplies writable storage for bytes, aligned and typed
    // for the requested HAL property. A USB device can vanish while querying.
    unsafe fn read(&self, id: u32, dst: *mut c_void, mut bytes: u32) -> Result<u32, AudioError> {
        check(unsafe { AudioObjectGetPropertyData(id, self, 0, ptr::null(), &mut bytes, dst) })?;
        Ok(bytes)
    }

    // SAFETY: T must be the exact scalar type returned by this property.
    unsafe fn value<T: Copy + Default>(&self, id: u32) -> Result<T, AudioError> {
        let mut out = T::default();
        let bytes = size_of::<T>() as u32;
        if unsafe { self.read(id, ptr::from_mut(&mut out).cast(), bytes)? } != bytes {
            return Err(unavailable());
        }
        Ok(out)
    }

    // kAudioHardwarePropertyDevices and AudioChannelLayout both contain
    // 32-bit words. Recheck the returned size in case the device list shrank.
    fn words(&self, id: u32) -> Result<Vec<u32>, AudioError> {
        let size = self.size(id)?;
        if size == 0 {
            return Ok(Vec::new());
        }
        if !size.is_multiple_of(4) || size > 1024 * 1024 {
            return Err(unavailable());
        }
        let mut data = vec![0u32; size as usize / 4];
        let used = unsafe { self.read(id, data.as_mut_ptr().cast(), size)? };
        if !used.is_multiple_of(4) || used > size {
            return Err(unavailable());
        }
        data.truncate(used as usize / 4);
        Ok(data)
    }
}

struct Text(*const c_void);

impl Text {
    fn get(id: u32, key: &Address) -> Result<Self, AudioError> {
        // SAFETY: The UID and name properties transfer a retained CFString.
        let value: *const c_void = unsafe { key.value(id)? };
        if value.is_null() {
            return Err(unavailable());
        }
        Ok(Self(value))
    }

    fn string(&self) -> String {
        // SAFETY: self retains the CFString. CFIndex counts UTF-16 code units.
        let length = unsafe { CFStringGetLength(self.0) };
        let mut utf16 = vec![0; length as usize];
        unsafe {
            CFStringGetCharacters(
                self.0,
                Range {
                    location: 0,
                    length,
                },
                utf16.as_mut_ptr(),
            )
        };
        String::from_utf16_lossy(&utf16)
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

fn unavailable() -> AudioError {
    AudioError::Device(
        "音声出力先が利用できません。再接続するか、音声設定で出力先を選び直してください。".into(),
    )
}

fn is_output(id: u32) -> bool {
    id != 0
        && unsafe { ALIVE.value::<u32>(id) }.is_ok_and(|v| v != 0)
        && STREAMS.size(id).is_ok_and(|bytes| bytes >= 4)
}

fn endpoints() -> Result<impl Iterator<Item = (u32, Text)>, AudioError> {
    Ok(DEVICES
        .words(SYSTEM)?
        .into_iter()
        .filter(|&id| is_output(id))
        .filter_map(|id| Some((id, Text::get(id, &UID).ok()?))))
}

pub fn output_devices() -> Result<Vec<(String, String)>, String> {
    Ok(endpoints()
        .map_err(|e| e.to_string())?
        .filter_map(|(id, uid)| {
            let uid = uid.string();
            if uid.trim().is_empty() || uid == "default" || uid.chars().any(char::is_control) {
                return None;
            }
            let name = Text::get(id, &NAME)
                .ok()
                .map(|s| s.string().trim().replace(['\t', '\r', '\n'], " "))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("オーディオ出力 {id}"));
            Some((uid, name))
        })
        .collect())
}

pub(super) struct Device {
    id: u32,
    uid: Text,
    follow_default: bool,
}

impl Device {
    pub fn select(endpoint: Option<&str>) -> Result<Self, AudioError> {
        let (id, uid) = match endpoint {
            Some(target) => endpoints()?
                .find(|(_, uid)| uid.string() == target)
                .ok_or_else(unavailable)?,
            None => {
                // SAFETY: the default output property contains an AudioDeviceID.
                let id = unsafe { DEFAULT.value::<u32>(SYSTEM)? };
                if !is_output(id) {
                    return Err(unavailable());
                }
                (id, Text::get(id, &UID)?)
            }
        };
        Ok(Self {
            id,
            uid,
            follow_default: endpoint.is_none(),
        })
    }

    pub fn uid(&self) -> *const c_void {
        self.uid.0
    }

    pub fn changed(&self) -> bool {
        if !is_output(self.id)
            || (self.follow_default
                && unsafe { DEFAULT.value::<u32>(SYSTEM) }.ok() != Some(self.id))
        {
            return true;
        }
        // HAL object IDs can be recycled after a disconnect.
        !Text::get(self.id, &UID).is_ok_and(|now| unsafe { CFEqual(now.0, self.uid()) } != 0)
    }

    pub fn native_mix(&self) -> Mix {
        let rate = unsafe { RATE.value::<f64>(self.id) }
            .unwrap_or_default()
            .round() as u32;
        let channels = channel_count(self.id).unwrap_or_default();
        let mask = LAYOUT
            .words(self.id)
            .ok()
            .and_then(|layout| speaker_mask(&layout))
            .unwrap_or_default();
        Mix::native(rate, channels, mask)
    }
}

// AudioBufferList starts with a count followed by pointer-aligned AudioBuffers.
// vcat only exposes up to eight channels. Ignore larger or ambiguous lists.
fn channel_count(id: u32) -> Option<u16> {
    #[repr(C)]
    #[derive(Copy, Clone, Default)]
    struct Buffer {
        channels: u32,
        bytes: u32,
        data: *mut c_void,
    }
    #[repr(C)]
    #[derive(Default)]
    struct List {
        count: u32,
        buffers: [Buffer; 8],
    }

    let mut list = List::default();
    let bytes = CHANNELS.size(id).ok()?;
    if bytes as usize > size_of::<List>() {
        return None;
    }
    let read = unsafe {
        CHANNELS
            .read(id, ptr::from_mut(&mut list).cast(), bytes)
            .ok()?
    };
    let buffers = list.buffers.get(..list.count as usize)?;
    if (read as usize) < std::mem::offset_of!(List, buffers) + size_of_val(buffers) {
        return None;
    }
    let n = buffers
        .iter()
        .try_fold(0u32, |n, b| n.checked_add(b.channels))?;
    n.try_into().ok()
}

// FFmpeg emits channels in increasing mask order. On 7.1, that puts the
// rear pair before the side pair, the reverse of AudioUnit / MPEG 7.1 C.
pub(super) fn queue_layout(mask: u32) -> (u32, u32) {
    match mask {
        0x60f => (MPEG_5_1_A, 0),
        0x3f => (WAVE_5_1_B, 0),
        0x63f => (WAVE_7_1, 0),
        _ => (BITMAP, mask),
    }
}

fn speaker_mask(layout: &[u32]) -> Option<u32> {
    let &[tag, bitmap, n, ref desc @ ..] = layout else {
        return None;
    };
    match tag {
        MPEG_5_1_A => Some(0x60f),
        WAVE_5_1_B => Some(0x3f),
        MPEG_7_1_C | WAVE_7_1 => Some(0x63f),
        BITMAP => Some(bitmap),
        0 => {
            // Each AudioChannelDescription is five words. Core Audio has
            // explicit rear labels 33/34 outside its 32-bit channel bitmap.
            if n > 8 || desc.len() < n as usize * 5 {
                return None;
            }
            let mut mask = 0u32;
            let mut rear = 0u32;
            for ch in desc.as_chunks::<5>().0.iter().take(n as usize) {
                match ch[0] {
                    1..=18 => mask |= 1 << (ch[0] - 1),
                    33 => rear |= 0x10,
                    34 => rear |= 0x20,
                    _ => return None,
                }
            }
            // In a 5.1 or 7.1 description Ls/Rs (5/6) are the side
            // channels. Reserve FFmpeg's back slots for Rls/Rrs (33/34).
            if rear != 0 || mask == 0x3f {
                let sides = (mask & 0x30) << 5;
                mask = (mask & !0x30) | sides | rear;
            }
            (mask.count_ones() == n).then_some(mask)
        }
        _ => {
            let mut size = 4;
            let mut bits = 0u32;
            // SAFETY: BitmapForLayoutTag takes a layout tag and returns a UInt32.
            let result = unsafe {
                AudioFormatGetProperty(
                    u32::from_be_bytes(*b"bmtg"),
                    4,
                    &tag,
                    &mut size,
                    ptr::from_mut(&mut bits).cast(),
                )
            };
            (result == 0 && size == 4).then_some(bits)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_audio_confirms_each_output_tag_matches_ffmpeg_sample_order() {
        // kAudioFormatProperty_ChannelLayoutForTag works without a device.
        for (mask, labels) in [
            (0x60f, &[1, 2, 3, 4, 5, 6][..]),
            (0x3f, &[1, 2, 3, 4, 33, 34]),
            (0x63f, &[1, 2, 3, 4, 33, 34, 5, 6]),
        ] {
            let (tag, _) = queue_layout(mask);
            let mut layout = [0u32; 3 + 8 * 5];
            let mut bytes = size_of_val(&layout) as u32;
            // SAFETY: a 3-word header and space for 8 channel descriptions.
            let status = unsafe {
                AudioFormatGetProperty(
                    u32::from_be_bytes(*b"cmpl"),
                    4,
                    &tag,
                    &mut bytes,
                    layout.as_mut_ptr().cast(),
                )
            };
            assert_eq!(status, 0, "Core Audio rejected tag {tag:#x}");
            assert_eq!(layout[2] as usize, labels.len());
            for (i, &label) in labels.iter().enumerate() {
                assert_eq!(layout[3 + i * 5], label, "tag {tag:#x}, channel {i}");
            }
            assert_eq!(speaker_mask(&layout), Some(mask));
        }
    }

    #[test]
    fn surround_layouts_keep_side_and_rear_channels_in_ffmpeg_order() {
        for (labels, mask, tag) in [
            (&[1, 2, 3, 4, 5, 6][..], 0x60f, MPEG_5_1_A),
            (&[1, 2, 3, 4, 33, 34], 0x3f, WAVE_5_1_B),
            (&[1, 2, 3, 4, 5, 6, 33, 34], 0x63f, WAVE_7_1),
            (&[1, 2, 3, 4, 33, 34, 5, 6], 0x63f, WAVE_7_1),
        ] {
            let mut layout = vec![0, 0, labels.len() as u32];
            for &label in labels {
                layout.extend([label, 0, 0, 0, 0]);
            }
            assert_eq!(speaker_mask(&layout), Some(mask));
            assert_eq!(queue_layout(mask), (tag, 0));
            assert_eq!(speaker_mask(&[tag, 0, 0]), Some(mask));
        }
        assert_eq!(speaker_mask(&[MPEG_7_1_C, 0, 0]), Some(0x63f));
        assert_eq!(queue_layout(0x107), (BITMAP, 0x107));
    }

    #[test]
    fn native_layouts_reject_ambiguous_or_truncated_channel_descriptions() {
        assert_eq!(speaker_mask(&[BITMAP, 0x60f, 0]), Some(0x60f));
        assert_eq!(
            speaker_mask(&[0, 0, 2, 1, 0, 0, 0, 0, 2, 0, 0, 0, 0]),
            Some(3)
        );
        assert_eq!(speaker_mask(&[0, 0, 2, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0]), None);
        assert_eq!(speaker_mask(&[0, 0, 2, 1, 0, 0, 0, 0]), None);
        assert_eq!(speaker_mask(&[0, 0, 1, u32::MAX, 0, 0, 0, 0]), None);
    }

    #[test]
    fn endpoint_selection_never_substitutes_a_missing_device() {
        assert!(Device::select(Some("vcat-no-such-uid")).is_err());
        for (uid, label) in output_devices().unwrap() {
            assert!(!label.trim().is_empty());
            assert!(!label.contains(['\t', '\r', '\n']));
            let selected = Device::select(Some(&uid)).unwrap();
            assert_eq!(selected.uid.string(), uid);
            assert!(!selected.follow_default);
        }
    }
}
